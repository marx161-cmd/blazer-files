# 01: Material Files plumbing → Rust core design

Status: study, 2026-11-27. Nothing was built or run. Source: `~/builds/android/filemanagers/MaterialFiles`
at commit `93c33396` (2026-10-15), GPL-3.0 (`LICENSE`).

Paths are relative to `app/src/main/java/me/zhanghai/android/files/` unless they start with `app/` or `mime/`.
`file.kt:N` means a line number in the real file. **[I]** marks an inference or a claim I did not check. Everything
else was read in the code.

Licence note: this document describes *behaviour* so it can be re-implemented. Copying Material Files code (or the
generated MIME table `compat/MimeTypeMapCompat.kt`) into our tree would make the result GPL-3.0. Decide this before
anyone pastes code.

---

## 0. Short version

- Material Files is a full **`java.nio.file` implementation**: one `FileSystemProvider` per URI scheme, `Path`
  objects that are **byte strings** (not UTF-16), and one generic copy/move/walk layer that works on any `Path`. Root
  access is the same provider API forwarded over Binder (AIDL) to a second process started with `su`.
- Each backend is a thin adapter over a library: syscalls through its own JNI (`app/src/main/jni/syscall.c`),
  libarchive, smbj, sshj, commons-net, dav4jvm/OkHttp, ContentResolver.
- The job engine (`filejob/FileJobs.kt`, 2.3k lines) is one big file. Each job **scans first** (count + bytes), then
  walks the tree calling `copyOrMove` per node. Questions to the user (conflict, error) block the worker thread until a
  dialog answers. Cancel is `Thread.interrupt()`, checked after each chunk and each walk entry.
- The listing pipeline is: `newDirectoryStream` (names only) → **one `lstat` (+ `readlink` + `stat` for links) per
  entry** → a collation key per entry → sort in the UI. Any change reloads the whole directory.
- What to keep: byte paths, stat-in-listing for network backends, delete the partial target on failure, metadata errors
  never fatal, progress as throttled deltas, the conflict state machine, the GLib-style natural sort key.
- What to fix: a real bug in xattr copy, a symlink-replace bug, no fsync before deleting the source in a move,
  delete-target-before-replace, "into itself" checks done on path prefixes, scan errors that abort the job, unlimited
  job threads, no network timeouts, no SFTP host-key check, plain-text stored passwords. Section 8 lists them.
- Rust design (section 7): a **synchronous** `Backend` trait called from engine worker threads. Network backends own
  one tokio runtime inside. A `Location` = backend-instance key + byte path. A job engine with a bounded queue,
  pollable fixed-size progress snapshots and a park/answer protocol for questions. A flat binary listing buffer with an
  arena (Kotlin reads it with `ByteBuffer` and does not parse objects). Root is a helper process started with `su` that
  runs the same `LocalBackend` and speaks the same request enum. SAF / ContentResolver stay in Kotlin and plug into the
  engine through a `HostOps` callback whose calls are per file (never per chunk): file descriptors cross, bytes do not.

---

## 1. How the layer is built

### 1.1 The abstraction: `java.nio.file` via a backport

- The app depends on `me.zhanghai.android.retrofile` (`app/build.gradle:208`), a backport of `java.nio.file` as
  `java8.nio.file`, so it also runs on old API levels [I: inferred from the `Java8Path` casts in the clients].
- Registration: `provider/FileSystemProviders.kt`. `install()` makes `LinuxFileSystemProvider` the default provider
  and registers Archive, Content, Document, Ftp/Ftps/Ftpes, Sftp, Smb and WebDav/WebDavs. In the root process it
  registers **only Linux and Archive** (`if (!isRunningAsRoot)`). `FileSystemProviders[scheme]` does the lookup.
  `overflowWatchEvents` makes watch services send one OVERFLOW instead of real events (this is enabled in the root
  process, `root/RootFileService.kt:58`).
- Each backend provides:
  - a `FileSystemProvider` (an object or singleton)
  - a `FileSystem` per "authority" (server, archive file, SAF tree)
  - a `Path` class
  - `BasicFileAttributes` / `PosixFileAttributes` data classes
  - a `FileAttributeView`
  - optionally a `FileStore`, a `WatchService` and the app's own extra interfaces:
    - `PathObservableProvider.observe(path, intervalMillis)` (`provider/common/PathObservableProvider.kt`)
    - `Searchable.search(dir, query, intervalMillis, listener)` (`provider/common/Searchable.kt`)

  The JDK methods a backend implements are `newByteChannel`/`newFileChannel`/`newInputStream`/`newOutputStream`,
  `newDirectoryStream`, `createDirectory`, `createSymbolicLink`, `createLink`, `delete`, `readSymbolicLink`, `copy`,
  `move`, `isSameFile`, `isHidden`, `getFileStore`, `checkAccess`, `readAttributes`, `getFileAttributeView`. String
  attribute access (`readAttributes(path, "posix:*")`, `setAttribute`) is not supported anywhere.
- The base classes in `provider/common/` are listed below.

  | Class | File | Role |
  |---|---|---|
  | `ByteString` | `ByteString.kt` | Immutable byte array. File names are never decoded. |
  | `ByteStringListPath<T>` | `ByteStringListPath.kt` | Path = `separator` + `isAbsolute` + `List<ByteString>` segments. Rejects NUL. `normalize`/`resolve`/`relativize` are plain segment arithmetic. Equality includes the `FileSystem`, so the same path on two servers is two different paths. |
  | `AbstractPath`, `CovariantPath` | | Generic path helpers |
  | `PosixFileAttributes` | `PosixFileAttributes.kt` | Adds `type(): PosixFileType`, `mode(): Set<PosixFileModeBit>?`, `owner/group: PosixUser/PosixGroup` (id + optional name), `seLinuxContext(): ByteString?`, and a `fileKey(): Parcelable` |
  | `PosixFileType` | `PosixFileType.kt` | `UNKNOWN, DIRECTORY, CHARACTER_DEVICE, BLOCK_DEVICE, REGULAR_FILE, FIFO, SYMBOLIC_LINK, SOCKET` |
  | `PosixFileAttributeView` | `PosixFileAttributeView.kt` | `setOwner`, `setGroup`, `setMode`, `setSeLinuxContext`, `restoreSeLinuxContext`, plus the JDK `setTimes` |
  | `PosixFileMode` | `PosixFileMode.kt:28-40` | Create defaults: files `0666`, directories `0777` (umask applies) |
  | `OpenOptions` | `OpenOptions.kt` | Normalises the JDK flags. No read/write given → read. APPEND alone → write. DELETE_ON_CLOSE ⇒ NOFOLLOW. READ+APPEND and APPEND+TRUNCATE are rejected. Without write, the create/truncate flags are cleared. |
  | `CopyOptions` | `CopyOptions.kt` | `replaceExisting`, `copyAttributes`, `atomicMove`, `noFollowLinks`, `progressIntervalMillis`, `progressListener: (Long)->Unit` |
  | `ProgressCopyOption` | `ProgressCopyOption.kt` | The listener rides inside the copy options and is Parcelable through a `RemoteCallback`, so progress also works across Binder (root). |
  | `LinkOptions`, `AccessModes` | | Flag holders |
  | `AbstractFileByteChannel` | `AbstractFileByteChannel.kt` | Seekable channel base for the network backends: 1 MiB read buffer + one async prefetch (`BUFFER_SIZE` l.296), 15 s per read (`TIMEOUT_MILLIS` l.297). A seek inside the buffer is free; outside it, the prefetch is cancelled. Append mode: reads throw and position = size. |
  | `ForeignCopyMove` | `ForeignCopyMove.kt` | Copy/move between two *different* providers: stream + `setTimes` |
  | `PathExtensions.copyTo/moveTo` | `PathExtensions.kt:48,115` | Dispatch: same provider → `provider.copy/move`, else `ForeignCopyMove` |
  | `InputStream.copyTo` | `InputStreamExtensions.kt:15` | 8 KiB buffer, interrupt check per chunk, progress deltas throttled to the interval |
  | `WalkFileTreeSearchable` | `WalkFileTreeSearchable.kt` | Generic search, used by every backend |
  | `AbstractPathObservable` | `AbstractPathObservable.kt` | Observer list. Each observer is a `ThrottledRunnable` on one shared HandlerThread. |
  | `WatchServicePathObservable` | `WatchServicePathObservable.kt` | `newWatchService` + register CREATE/DELETE/MODIFY; a thread blocks in `take()`. Any event → notify (no event detail is used). |
  | `PollingWatchService` | `PollingWatchService.kt` | Lists the directory every 1000 ms (`POLL_INTERNAL_MILLIS` l.193) and diffs the attribute maps |
  | `LocalWatchService` | `LocalWatchService.kt` | Only the app's *own* changes: the network clients call `onEntryCreated/Deleted/Modified` after each change. The channel and stream wrappers report "modified" on write. |
  | `FileSystemCache` | `FileSystemCache.kt` | `HashMap<K, WeakReference<FS>>` (used for archives) |

- **Exceptions are the error model.** Errors map to `NoSuchFileException`, `FileAlreadyExistsException`,
  `AccessDeniedException`, `DirectoryNotEmptyException`, `NotDirectoryException`, `AtomicMoveNotSupportedException`,
  `FileSystemLoopException`, plus the app's own `IsDirectoryException`, `ReadOnlyFileSystemException`,
  `InvalidFileNameException` and `UserActionRequiredException` (`provider/common/UserActionRequiredException.kt`,
  which carries an Intent to launch and a continuation; used for the archive password and SAF grants).
  `InterruptedIOException` means cancel. The errno → exception table is
  `provider/linux/syscall/SyscallException.kt:57-69`:

  | errno | Exception |
  |---|---|
  | EACCES, EPERM | AccessDenied |
  | EEXIST | AlreadyExists |
  | EISDIR | IsDirectory |
  | ELOOP | Loop |
  | ENOTDIR | NotDirectory |
  | ENOTEMPTY | NotEmpty |
  | ENOENT | NoSuchFile |
  | EROFS | ReadOnly |
  | anything else | generic |

  Context-specific mappings: EXDEV → `AtomicMoveNotSupported`, only when the caller asked for an atomic move.
  EINVAL → `InvalidFileName`, only for create-type calls.

### 1.2 How each concept is modelled

**Attributes**
- Local (`provider/linux/LinuxFileAttributes.kt:37-56`, `LocalLinuxFileAttributeView.kt:29-65`):
  - `stat`/`lstat`, then `getpwuid` and `getgrgid` for **every** stat (no cache).
  - Then `getfilecon`/`lgetfilecon` for the SELinux label. ENODATA → empty string; any other error → null.
  - `creationTime = mtime`: no statx, no btime.
  - `fileKey = (st_dev, st_ino)`.
- Network backends fill only what the protocol has. For example SFTP has mtime in whole seconds; FTP has mtime only.

**Permissions**
- Mode bits are a `Set<PosixFileModeBit>`, so setuid, setgid and sticky are included.
- `setMode` on a symlink (NOFOLLOW) throws (`LocalLinuxFileAttributeView.kt:130-133`).
- `checkAccess` uses `access(2)`; the code notes that `euidaccess` is missing on Android
  (`LocalLinuxFileSystemProvider.kt:288-291`).

**Symlinks**
- Every API takes `NOFOLLOW_LINKS`. `readSymbolicLink` returns a `ByteStringPath`, a provider-less byte path, because
  the target may be relative or point outside the file system.
- The listing resolves links itself: `FileItem` holds both `lstat` and `stat` of the target, and a null target stat
  means a broken link.
- Copy never follows links: the job engine always passes NOFOLLOW (`filejob/FileJobs.kt` `copyOrMove`).

**xattr / SELinux**
- `Syscall.llistxattr`/`lgetxattr`/`lsetxattr` exist. They are used only by `LinuxCopyMove`, which copies `user.*`
  always and all xattrs when `copyAttributes` is set.
- SELinux get/set goes through `me.zhanghai.android.libselinux` (`app/build.gradle:207`, `Syscall.kt:74,131,139,250`).
- `restorecon` calls the hidden framework method `SELinux.native_restorecon` by reflection (`Syscall.kt:228-240`).
  Before that, the path goes through `realpath` (`LocalLinuxFileAttributeView.kt:156-171`).
- Job types exist for both: `SetFileSeLinuxContextJob` and `RestoreFileSeLinuxContextJob`.

**Directory streams**
- `LinuxDirectoryStream` (`provider/linux/LinuxDirectoryStream.kt`) wraps `opendir`/`readdir64`. It skips `.` and
  `..` and returns only `Path`s.
- **`d_type` is read in JNI but never used** (`jni/syscall.c:1384`, `StructDirent.kt`).
- The listing then stats each entry by **full path**, not relative to a directory fd.
- Over Binder (root) the whole directory goes across at once as a list: `remote/ParcelableDirectoryStream.kt:25-31`,
  `ParcelSlicedList`.

**Watching**
- Local: one inotify fd per `LocalLinuxWatchService`, with a poll thread waiting on the inotify fd plus a socketpair
  used to wake it for register and cancel (`provider/linux/LocalLinuxWatchService.kt:85-100, 245-300`).
  - Watch mask: CREATE = `IN_CREATE|IN_MOVED_TO`; DELETE = `IN_DELETE_SELF|IN_DELETE|IN_MOVED_FROM`;
    MODIFY = `IN_MOVE_SELF|IN_MODIFY|IN_ATTRIB` (l.325-351).
  - `IN_DONT_FOLLOW` is added when the watched path is itself a symlink (l.138-152).
  - `IN_Q_OVERFLOW` → OVERFLOW for every key. `IN_IGNORED` → the key is invalidated.
  - 4 KiB read buffer.
- SMB: real CHANGE_NOTIFY. SFTP, FTP and WebDAV: `LocalWatchService`. Archive, root and others: none or polling
  (`*FileSystem.newWatchService`). Document and content: ContentObserver.
- The consumer ignores event detail. `filelist/PathObserver.kt` uses `observe(path, 1000 ms)`, and **any event reloads
  the whole directory**.

**Byte channels**
- Local: `open(2)` with the flags from `OpenOptionsLinuxExtensions.kt:12-41` (APPEND/TRUNC/CREAT/EXCL/SYNC/DSYNC;
  NOFOLLOW for noFollow or for deleteOnClose without createNew). The fd is wrapped as a JDK `FileChannel`.
  - `deleteOnClose` is emulated by unlinking right after `open` (`LocalLinuxFileSystemProvider.kt:97-103`).
  - The channel is wrapped so that **closing it asks the MediaScanner to scan the file**, and the file is also scanned
    at open (l.104-106).
- Network: `AbstractFileByteChannel` subclasses (section 2).

**Copy/move options**
- See `CopyOptions` above. `ATOMIC_MOVE` means "rename only, never fall back to copy+delete".
- `COPY_ATTRIBUTES` means owner + atime + all xattrs. Without it, mode and mtime are still copied.

### 1.3 Native part

- `app/src/main/jni/syscall.c` (1589 lines) is a hand-written JNI wrapper per syscall, called from
  `provider/linux/syscall/Syscall.kt`. The surface:
  - `access chmod chown lchown open close fcntl ioctl_int stat lstat statvfs mkdir rename link symlink readlink
    realpath remove opendir readdir closedir sendfile lutimens utimens lgetxattr llistxattr lsetxattr
    inotify_init1/add_watch/rm_watch/get_events socketpair poll read write`
  - `getpwuid/getpwnam/getpwent getgrgid/getgrnam/getgrent setmntent/getmntent/hasmntopt/endmntent mount`
- Things worth knowing:
  - `remove()` is libc `remove(3)`: unlink, else rmdir (`syscall.c:1451-1454`).
  - `getpwent` is emulated by walking uid 0..`AID_APP_START` through bionic `getpwuid` (`syscall.c:473-492`). Bionic
    has no passwd file; names like `u0_a123` are computed.
  - `getmntent_r` is backported for API < 22 (`syscall.c:698-770`).
  - `EINTR` is retried everywhere (`TEMP_FAILURE_RETRY`).
- `jni/hiddenapi.c`: `JNI_OnLoad` calls `VMRuntime.setHiddenApiExemptions` so the app can reflect into hidden APIs.
  A platform-signed priv-app may not need this [I].
- Not used anywhere: `statx`, `copy_file_range`, `renameat2`, `*at()` calls relative to a directory fd, `fsync`,
  `O_TMPFILE`, `fallocate`. Every gain the Rust core makes on local speed comes from these.

---

## 2. The backends

### 2.1 Linux / local (`provider/linux/`)

**Classes**
- `LinuxFileSystemProvider` (`LinuxFileSystemProvider.kt`) is a `RootableFileSystemProvider` that wraps
  `LocalLinuxFileSystemProvider` (does the work) and `RootFileSystemProvider` (the root proxy). Scheme `file`.

**Copy** (`LinuxCopyMove.copy`, `LinuxCopyMove.kt:27-225`)
1. `stat` the source (`lstat` with noFollow) and `lstat` the target.
2. Same `(dev, ino)` → report the size and return (no-op).
3. Target exists and replace is off → `FileAlreadyExists`.
4. Regular file:
   - Remove the target if it exists.
   - `open(source, O_RDONLY)`, then `open(target, O_WRONLY|O_TRUNC|O_CREAT[|O_EXCL], st_mode)`.
   - **Loop `sendfile` in 8 KiB chunks** (`SEND_FILE_COUNT = 8*1024`, l.23). Check interrupt after each chunk. Report
     a progress delta every `progressIntervalMillis` (l.89-108).
   - On failure: close and **unlink the target** (l.110-123).
5. Directory: remove the target if present, then `mkdir(target, st_mode)`. **Not recursive**: the job engine does
   the recursion.
6. Symlink: `readlink` + `symlink`. On EEXIST with replace: remove and try again (l.149-177). **Bug:** after a
   successful retry the code falls through to `throw e` at l.174-175, so replacing an existing symlink always reports
   failure.
7. Anything else (fifo, device, socket) → `FileSystemException`.
8. Afterwards, errors are only logged:
   - `lchown` only with `copyAttributes`. Ownership is set *before* chmod so setuid bits survive.
   - `chmod` always, except on symlinks.
   - `lutimens(atime only with copyAttributes else UTIME_OMIT, mtime always)`.
   - xattrs: `user.*` always, all with copyAttributes. **Bug: the values are read from the target, not the source:**
     `Syscall.lgetxattr(target, xattrName)` at l.219, so xattr copy does nothing useful.
9. No `fsync` anywhere.

**Move** (`LinuxCopyMove.move`, l.234-303)
1. `lstat` both. Same `(dev, ino)` → return as a no-op.
2. Target exists and replace is off → AlreadyExists. Otherwise **remove the target first** (l.258-262); this fails
   with ENOTEMPTY for a non-empty directory.
3. `rename()`.
4. If the rename fails:
   - With ATOMIC_MOVE: map EXDEV → AtomicMoveNotSupported and throw.
   - Otherwise: `copy(copyAttributes = true, noFollow = true)`, then `remove(source)`. If that remove fails with
     anything but ENOENT, **remove the target** (undo) and throw.
   - Because `copy` of a directory is not recursive, the engine drives directory moves itself (section 4).
5. **Case-only rename on casefolded storage** [I, reasoning]: `/data/media` on the Pixel is f2fs with casefold [I],
   and FUSE `/storage/emulated` matches names case-insensitively. There, `lstat("A.txt")` returns the inode of
   `a.txt`, so the "same file" check at l.250-253 returns early and **renaming a→A silently does nothing**.
   `RenameFileJob` goes through exactly this path (`moveAtomically`, `FileJobs.kt:1546-1551`). Test this on the
   device.

**Other**
- `isSameFile`: `lstat` dev+ino (`LocalLinuxFileSystemProvider.kt:231-253`).
- Hidden: the name starts with `.` (l.255-260).
- `toRealPath` is unsupported (`LinuxPath.kt:69-71`).
- `LocalLinuxFileStore` (`LocalLinuxFileStore.kt`): parses `/proc/self/mounts` with `getmntent`; the last entry for a
  mount point wins (l.53-70). `isReadOnly` = the `ro` mount option. `setReadOnly` remounts with `MS_REMOUNT`, and on
  EACCES/EROFS tries `ioctl(BLKROSET, 0)` on the block device before trying again (l.117-140). This is the "Remount"
  button in the error dialog (root only).
- `MediaScanner` (`provider/linux/media/MediaScanner.kt`): `MediaScannerConnection.scanFile` after create, open/close,
  delete, link, copy and move. It does nothing in the root process. There is an Android 10 workaround that deletes the
  MediaStore row by hand.
- `LinuxPath.isRootRequired` (`LinuxPath.kt:87-139`): a path is "accessible without root" only if it lies under a
  `StorageVolume` directory and, on API 30+, is not under `Android/data` or `Android/obb` of another package (obb is
  allowed if `REQUEST_INSTALL_PACKAGES` is granted).

### 2.2 Archive (`provider/archive/`)

**Library and formats**
- `me.zhanghai.android.libarchive:1.1.7` (`app/build.gradle:206`): the author's JNI binding of C libarchive.
- Reading enables every format and filter: `readSupportFilterAll` + `readSupportFormatAll`
  (`archiver/ReadArchive.kt:37-38,79-80`). The UI offers "open as archive" only for a MIME allow-list
  (`file/MimeTypeTypeExtensions.kt:11-41`). Nested archives are never browsed (`filelist/PathExtensions.kt:22`).
- Writing allows only ZIP (no filter), TAR+XZ and 7z (`filelist/CreateArchiveDialogFragment.kt:90-95`). A password is
  allowed for ZIP only, as `encryption=aes256` (`archiver/WriteArchive.kt:39-47`).

**URI and file system model**
- URI: `archive:///<uri of the archive file>?<path inside>`. The outer file can be on any backend because reading
  uses `newByteChannel`/`newInputStream` on the outer path (`ArchiveReader.kt:135-163`).
- One `ArchiveFileSystem` per archive file, kept in a weak cache.
- Root is chosen by delegating to the outer path (`ArchivePath.kt:81-84`).
- Fully read-only: copy and move inside throw `ReadOnlyFileSystemException`; `newByteChannel` is unsupported, so
  entries are streams only.

**Index**
- On first access, `ArchiveReader.readEntries` reads **every header once** and builds `entries: Map<Path, Entry>`
  and `tree: Map<Path, List<Path>>` (`ArchiveReader.kt:37-102`).
- Names are resolved against `/` and normalised, which blocks `../` escapes.
- The first entry with a given name wins. Missing parent directories are synthesised with the default mode and no
  mtime.
- Invalidation only happens on an explicit user reload (`ArchiveFileSystem.kt:122-129`, via
  `filelist/FileListViewModel.kt:71-76`). There is **no mtime/size check** on the archive file.

**Reading an entry**
- Re-opens the archive and scans headers until the name matches, then streams `readData` (`ArchiveReader.kt:105-128`).
  Cost is O(offset of the entry) per open, and a solid 7z/RAR decompresses everything before the entry [I].
- Prefers a seekable channel with a cached `size()` (zip and 7z need seek). Falls back to a plain stream.
- Interrupt → `ArchiveException(EINTR)`, which is mapped back to `InterruptedIOException`
  (`ArchiveExceptionExtensions.kt:20-91`).

**Opening an entry in another app**
- `FileProvider` cannot serve an archive entry (no byte channel), so `OpenFileJob` **extracts it to
  `externalCacheDir/open_cache/<name>`** and launches the intent from there (`filejob/FileJobs.kt:1473-1534`).
- That cache is never cleaned up [I: no cleanup code found].

**Passwords**
- Kept only in memory, per file system (`ArchiveFileSystem.kt:54,113-120`). Every open passes all known passwords
  with `readAddPassphrase`.
- "Password needed" is detected by **matching libarchive's message text** ("Incorrect passphrase" / "Passphrase
  required for this entry", `ArchiveExceptionExtensions.kt:17-28`). It becomes `ArchivePasswordRequiredException`, a
  `UserActionRequiredException`: a dialog adds the password, then the job retries.

**Encoding**
- libarchive is told UTF-8. For each field, `*Utf8` is used if present; otherwise the raw bytes are decoded with
  **one global user setting** `ARCHIVE_FILE_NAME_ENCODING` (`ReadArchive.kt:36,78,199-200`, `ArchiveReader.kt:190-207`).
  There is no automatic detection. Names are always written as UTF-8.

**Metadata and links**
- mtime/atime/birthtime are used only if set (`ReadArchive.kt:142-197`). uid 0 and "unset" look the same (TODO in the
  code).
- Symlink targets are exposed but never resolved inside the archive.
- **Hardlink entries are ignored** (`ArchiveEntry.hardlink` is never read), so tar hardlinks show as files of size 0
  [I].

**Writing** (`ArchiveFileJob`, `FileJobs.kt:611-720`)
- Scan, then open the output with `CREATE_NEW`, then walk the sources.
- Each entry gets mtime, owner, group and mode. Symlinks are stored as links.
- Progress through `copyTo`. **The partial archive is deleted on failure.**

### 2.3 SMB (`provider/smb/`)

**Libraries**
- smbj 0.11.5, pinned (0.12+ broke anonymous auth; `app/build.gradle:156-160`).
- `rapid7 dcerpc` for share enumeration (SRVSVC).
- jcifs-ng only for NetBIOS name resolution (`smb/client/Client.kt:655-665`) and for LAN discovery
  (`storage/LanSmbServerListLiveData.kt`: master-browser enumeration + a /24 NetBIOS sweep on a 60-thread pool).

**URI and paths**
- `smb://[DOMAIN\]user@host[:port]/share/path`.
- `Authority(host, port, username, domain)`. The password is never in the URI; it comes from `Authenticator` →
  `storage/SmbServerAuthenticator.kt`.

**Sessions**
- One `SMBClient` with default config. `sessions: Map<Authority, Session>` (`Client.kt:79-81`).
- A session is reused while connected, otherwise rebuilt. On an auth failure the connection is closed explicitly,
  because a reused connection would later fail with "no credits" (l.615-653).
- **No explicit timeouts** (smbj defaults).

**Listing**
- Server root: list shares over DCE/RPC and filter out printer, device and IPC shares (l.114-141).
- Inside a share: `FileIdFullDirectoryInformation`, which gives full attributes per entry.
- **Each entry's attributes go into a one-shot `WeakHashMap` cache** that the following `stat` consumes, so a
  listing costs one round trip (l.83,143-167,499-507). The same trick is used in SFTP, FTP, WebDAV and the document
  backend.
- `fileKey = (authority, share, fileId)` when `fileId != 0` (`SmbFileKey.kt`).

**Open → SMB2 CREATE disposition** (`OpenOptionsSmbExtensions.kt`)

| Open options | Disposition |
|---|---|
| createNew | `FILE_CREATE` |
| create + truncate | `FILE_OVERWRITE_IF` |
| create | `FILE_OPEN_IF` |
| truncate | `FILE_OVERWRITE` |
| none of these | `FILE_OPEN` |

- `FILE_WRITE_THROUGH` for sync. `FILE_DELETE_ON_CLOSE`. `FILE_OPEN_REPARSE_POINT` for noFollow/createNew.

**Byte channel**
- Full random access.
- **In-flight reads are never cancelled**, because cancelling breaks smbj's sequence numbers (`shouldCancelRead =
  false`, `Client.kt:754-755`).

**Copy and move**
- Copy on the same session uses **server-side copy** (`serverCopy`, i.e. FSCTL_SRV_COPYCHUNK [I]). smbj reports
  cumulative progress, which is converted to deltas (`Client.kt:339-438`). Otherwise the data is streamed.
- Rename: open with DELETE and call `rename(replaceIfExists = true)`. Another share or server → a synthetic
  `STATUS_NOT_SAME_DEVICE` → `AtomicMoveNotSupported` → copy fallback (l.442-473, `ClientException.kt:33-39`).
- Delete: `FILE_DELETE_ON_CLOSE`; `STATUS_DELETE_PENDING` counts as success.
- After a copy, times are set through `FileBasicInformation`. The security descriptor and EAs are not copied (TODO).

**Watching**
- **Real CHANGE_NOTIFY**, one thread per watched directory (`SmbWatchService.kt:100-192`).
- `STATUS_NOTIFY_ENUM_DIR` → OVERFLOW.
- The pending notify request is never cancelled: SMB2_CANCEL crashes smbj (#572).

**Error mapping**: the NTSTATUS table in `smb/client/ClientException.kt:49-75`.

### 2.4 SFTP (`provider/sftp/`)

**Library and connection**
- sshj 0.40.0 + BouncyCastle (`app/build.gradle:165-171`).
- One SSH connection with one SFTP subsystem per `Authority(host, port, user)`, rebuilt when it closes
  (`sftp/client/Client.kt:226-260`). No timeouts set.
- **Host keys are not checked at all**: `PromiscuousVerifier` (l.240). Do not copy this.

**Auth**: password, or a PEM private key with an optional passphrase; the format is auto-detected
(`client/Authentication.kt`). No keyboard-interactive, no agent.

**Listing and attributes**
- READDIR with the attributes cached per entry.
- mtime/atime in seconds, `creation = mtime`, uid/gid without names, `fileKey = path` (`SftpFileAttributes.kt`).

**Open and channel**
- Open flags: READ/WRITE/APPEND/TRUNC/CREAT/EXCL. deleteOnClose, sync and dsync are unsupported.
- The channel is positional read/write; truncate is `setLength`.
- Closing ignores `NO_SUCH_FILE`, which some servers return when an upload was cancelled (`client/FileByteChannel.kt:105-115`).

**Copy and move**
- **No server-side copy**: data always goes through the phone (`SftpCopyMove.kt:26-214`).
- A source without the permissions attribute is refused.
- After copy, `setstat` sets uid/gid (only with copyAttributes), mode and times. SFTP cannot leave atime untouched, so
  without copyAttributes atime is set to now.
- `RENAME` does not overwrite (SFTP v3), hence move deletes the target first.

**Other**: `checkAccess` opens the file to test it. `toRealPath` → `canonicalize`. Error mapping:
`client/ClientException.kt:32-47`. OpenSSH mostly returns the generic `FAILURE` [I].

### 2.5 FTP / FTPS / FTPES (`provider/ftp/`)

**Library and URI**
- commons-net 3.13.0.
- Schemes: `ftp` (21), `ftps` (implicit TLS, 990), `ftpes` (explicit AUTH TLS, 21).
- Mode and encoding live in the URI query: `?mode=active|passive&encoding=<charset>`, default passive + UTF-8
  (`FtpFileSystemProvider.kt:109-121`, `client/Authority.kt:31-37`). Anonymous = user `anonymous`, password `guest`.

**Connection pool** (the only real pool in the app)
- `Map<Authority, List<FTPClient>>`. On acquire, pop the last client and health-check it with `NOOP` (otherwise make
  a new one). On release, push it back.
- **No idle expiry** (FIXME, `client/Client.kt:41-66,124-128`).
- One command at a time per control connection, so an open stream holds its client until close.

**Connection setup order** (l.78-117)
1. `controlEncoding` **before** connect.
2. `LIST -a`.
3. Passive mode **after** connect.
4. For FTPS: `PBSZ 0` + `PROT P`.
5. `TYPE I`.

No timeouts are set (commons-net defaults are infinite [I]).

**Listing**: MLSD if the server advertises MLST, otherwise LIST. commons-net returns an empty list for an unknown
command, so the feature has to be checked first (`client/FTPClientCompat.kt:11-39`). Only mtime is used.

**Byte channel**
- Requires REST. **Each 1 MiB read is `REST`+`RETR`; each write is `REST`+`STOR`.**
- Cancelled reads are joined, so the control connection is never used by two calls at once.

**Copy, move, delete**
- Copy is RETR→STOR on two pooled clients; no FXP.
- mtime is set with `MFMT` if available.
- Rename: RNFR/RNTO. Delete: DELE or RMD after a stat.

**Errors**: 530/532 → AccessDenied. **550 → NoSuchFile**, though 550 also covers permission denied and not empty.
553 → InvalidName (`client/NegativeReplyCodeException.kt:15-23`).

### 2.6 WebDAV (`provider/webdav/`)

**Library and URI**
- dav4jvm pinned to one commit; OkHttp from the shared `OkHttpClient` (defaults: 10 s connect/read/write [I]).
- Schemes `dav`/`davs` (written as `webdav`/`webdavs` in `FileSystemProviders.kt`); the HTTP URL is built with OkHttp
  (`WebDavPath.kt:91-101`).

**Client**
- `followRedirects(false)`: PROPFIND must not follow redirects. **A redirect is shown as a symlink** whose target is
  the Location header (`client/ResponseExtensions.kt:22-23`).
- In-memory cookie jar (`client/MemoryCookieJar.kt`).
- Auth: none, Basic/Digest, or a Bearer token **sent only to hosts in the same registrable domain**, which stops the
  token leaking through a redirect (`client/Authentication.kt:54-84`).

**Listing**: `PROPFIND Depth:1` for resourcetype, creationdate, getcontentlength and getlastmodified; the results are
cached per entry. A stat is `Depth:0`.

**Reads**: GET. The seekable channel sends **one `Range` GET per 1 MiB**: 206 is required, 416 means EOF
(`client/DavResourceCompat.kt:37-60`).

**Writes**
- Streaming PUT through an okio Pipe (`DavResourceCompat.kt:62-210`).
- Random-access writes only if an `OPTIONS` probe finds Apache PUT-with-Range or Sabre `PATCH` + `X-Update-Range`.
- Truncate is supported only to 0.

**Copy and move**
- Copy is **always GET→PUT through the phone**; WebDAV `COPY` is never used.
- Move = `MOVE overwrite=false` after deleting the target.
- **mtime is never set**: `setLastModifiedTime` returns immediately (`if (true) return`) because PROPPATCH fails on
  most servers (`client/Client.kt:213-228`).

**Errors**: 401/403 → AccessDenied, 404 → NoSuchFile, **409 → AlreadyExists** (409 also means "parent missing" in
WebDAV).

### 2.7 Root / remote (`provider/root/`, `provider/remote/`)

See section 3.

### 2.8 Document / SAF (`provider/document/`)

**Path model**
- `document:///<treeUri>?<path>`. One `DocumentFileSystem` per tree URI.
- A path is a **list of display names under the tree root**, not document IDs (`DocumentPath.kt`).

**Name → document ID** (`resolver/DocumentResolver.kt:508-565`)
- Resolve the parent recursively, then query the parent's children (DOCUMENT_ID, DISPLAY_NAME), **scan them in order
  for an exact name**, and cache *every* child seen.
- Two caches (l.65-67): path→docId (`WeakHashMap`), and each child's row as a one-row cursor that the next stat
  consumes once (l.407-432). So a listing needs no per-child query.
- The caches are cleared on the app's own rename/delete, **never on external changes**.

**Loading cursors**: if `EXTRA_LOADING` is set, the code waits for the cursor's ContentObserver and queries again
(l.586-610). `EXTRA_ERROR` and `EXTRA_INFO` are ignored.

**Attributes**
- LAST_MODIFIED, MIME_TYPE, SIZE, FLAGS. A directory = MIME `vnd.android.document/directory`. No symlinks.
- `setTimes` is unsupported, so **copies into SAF lose mtime**.

**Open**
- CREATE is emulated: `exists()`, then `createDocument(parent, "application/octet-stream", name)` (TODO: pass the
  real MIME), then `openFileDescriptor` → `FileChannel`.
- `checkAccess(WRITE)` really opens with `"w"`. On API < 29 it uses `"wa"` because `"w"` used to truncate
  (`DocumentFileSystemProvider.kt:365-374`).

**Copy and move**
- Same authority and the authority is not ExternalStorage, shell or MTP (`DocumentResolver.kt:51-63`) →
  `DocumentsContract.copyDocument`, which gives **no progress and cannot be interrupted**, then `renameDocument` if
  the name differs (undo on failure).
- Otherwise a manual copy: `createDocument(mime)`, stream `"r"` → `"wt"`, delete the partial file on error.
- Move: same parent → `renameDocument`; same authority (not MTP) → `moveDocument`; otherwise copy + remove (undo if
  the remove fails).
- Delete: `removeDocument(uri, parent)`, except on the authorities that lack it; fall back to `deleteDocument`.
- `renameDocument` may return a *different* URI, and the return value is always used (l.489-506).

**`ExternalStorageProviderHacks`** (`resolver/ExternalStorageProviderHacks.kt:35-73`): when listing `primary:Android`
and the provider leaves out `Android/data` and `Android/obb` (an Android 11+ restriction [I]), it queries those two
documents directly and merges them into the cursor.

**Observe**: a ContentObserver on the children cursor (`DocumentPathObservable.kt`).

**Errors**: `FileNotFoundException` → NoSuchFile, `SecurityException` → AccessDenied
(`provider/content/resolver/ResolverException.kt:18-23`).

### 2.9 Content (`provider/content/`)

- A single `content://` URI as a two-segment path `[encoded uri, display name]` with no parent (`ContentPath.kt:29-75`).
- Supported: input/output streams and file channels through `openAssetFileDescriptor`/`openFileDescriptor`; delete;
  MIME from `getType`; SIZE from `OpenableColumns`; observe. There is no mtime.
- It exists to treat an incoming VIEW/SEND URI as a `Path` (viewer, editor, "save as" via copy) [I].

### 2.10 Storage volumes, server entries, FileProvider (supporting pieces)

**Volumes**
- `storageManager.storageVolumes` (`compat/StorageManagerCompat.kt:23-29`), reloaded on the MEDIA_* broadcasts
  (`storage/StorageVolumeListLiveData.kt`). The path comes from a reflected `StorageVolume.getPath()`, or `directory`
  on API 30+.
- `/proc/self/mounts` is used only for file-store information, not to find volumes.

**Storage entries** (`storage/Storage.kt`, subclasses)
- `FileSystemRoot` (`/`), `PrimaryStorageVolume`, `DocumentTree`, `ExternalStorageShortcut` (opens the *system*
  DocumentsUI), `SmbServer`, `SftpServer`, `FtpServer`, `WebDavServer`.
- They are persisted as **one Parcel blob, Base64-encoded in SharedPreferences, with passwords and keys in plain
  text** (`settings/SettingLiveDatas.kt`, `Settings.STORAGES`).

**FileProvider** (`file/FileProvider.kt`) is how any `Path` is handed to other apps.
- A local file the app can read: a real fd.
- Anything else: `StorageManager.openProxyFileDescriptor` over a `SeekableByteChannel`, with the callbacks on a
  HandlerThread (l.188-347).
- A `DocumentPath` is exported as its own document URI so the data does not go through FUSE twice (l.378-385).

---

## 3. Root access

### 3.1 How Material Files does it

1. **Strategy.** `RootStrategy { NEVER, AUTOMATIC, ALWAYS }` (`root/RootStrategy.kt`). Inside the root process it is
   always NEVER (`root/RootablePath.kt:17-18`).
2. **Dispatch.** `RootableFileSystemProvider` (`root/RootableFileSystemProvider.kt`) wraps every provider call in
   `callRootable(path[, path2], isAttributeAccess) { … }` (`RootablePath.kt:21-64`). AUTOMATIC asks
   `path.isRootRequired()`, which is a **path-prefix rule** (`LinuxPath.kt:87-139`): under a StorageVolume and not
   under another app's Android/data|obb means no root. Anything else (`/data`, `/system`, …) goes to root. It does
   **not** try locally first and fall back to root on EACCES.
   - Exceptions: `getFileStore` and `getFileAttributeView` always use the local provider (l.116,123); the view is then
     a `RootablePosixFileAttributeView` that dispatches itself.
   - `observe` checks access first because creating an inotify watch is expensive (l.153-176).
3. **Launching** (`root/RootFileService.kt`, `LibSuFileServiceLauncher.kt`, `ShizukuFileServiceLauncher.kt`)
   - If Shizuku is running, Shizuku `bindUserService` is used. Otherwise **libsu** `RootService`
     (`com.github.topjohnwu.libsu:service:5.2.2`).
   - The libsu shell is built with `FLAG_MOUNT_MASTER` (**the global mount namespace**, not the app's) and
     `FLAG_REDIRECT_STDERR`, with a 15 s timeout (`TIMEOUT_MILLIS`).
   - It first checks that `su` exists by running `su --version`, because libsu never calls back if su is missing
     (l.44-60).
   - Then it creates the shell up front so errors can be handled, binds the RootService and waits for
     `onServiceConnected`, all under `withTimeout(15 s)` (l.54-136).
   - In the root process, `RootFileService.main()` builds a package context through the hidden
     `ActivityThread.getSystemContext().createPackageContext(…)`, installs the providers (Linux and Archive only) and
     turns on `overflowWatchEvents` (l.53-67).
4. **IPC** (`app/src/main/aidl/…/provider/remote/*.aidl`)
   - `IRemoteFileService` hands out `IRemoteFileSystemProvider` per scheme, `IRemoteFileSystem`,
     `IRemotePosixFileStore` and `IRemotePosixFileAttributeView`.
   - `IRemoteFileSystemProvider` mirrors the provider API one to one. Every method has an
     `out ParcelableException` (the exception is carried back and rethrown on the client, `ParcelableException.kt`).
   - Paths, attributes and options cross as Parcelables (`ParcelableObject`, `ParcelableSerializable`).
   - A directory is sent as **one complete list** (`ParcelableDirectoryStream`, using `ParcelSlicedList` to get past
     the Binder transaction size limit).
   - Byte I/O: `IRemoteSeekableByteChannel.read(out byte[])` / `write(in byte[])` and `IRemoteInputStream` copy bytes
     **through Binder** for every read.
   - `copy`/`move`/`search` are asynchronous:
     - The call takes a `RemoteCallback` for completion and returns a `RemoteCallback` that cancels the remote
       `Future` (`RemoteFileSystemProviderInterface.kt:85-115`).
     - The client blocks in `runBlocking/suspendCoroutine`. On a local interrupt it fires the cancel callback
       (`RemoteFileSystemProvider.kt:124-149`).
     - Progress listeners cross as `RemoteCallback`s inside `ProgressCopyOption`.
   - `RemoteInterface` (`remote/RemoteInterface.kt`) holds the binder lazily, uses a `linkToDeath` handler that
     forgets a dead binder (so the next call relaunches the service), and uses a weak death recipient so the proxy can
     still be garbage-collected.
   - Archives work under root because `ArchivePath` is a `RootablePath` and the root process registers the archive
     provider.

### 3.2 Rust equivalent on this device (`su` exists; APatch per the homelab notes)

Shape: **`blazer-rootd`, a separate executable built from the same workspace.** It contains `LocalBackend`
(+ `ArchiveBackend`) and serves `BackendRequest`/`BackendResponse` frames over a Unix socket.

**Shipping and launching**
- Ship it as `lib/arm64-v8a/libblazer_rootd.so`, an ELF executable with a `.so` name, so the package manager extracts
  it to `nativeLibraryDir` and the app may exec it. This is the usual trick (Termux, Shizuku) [I: confirm exec from
  `nativeLibraryDir` works for a priv-app with `useLegacyPackaging = true`. Spec line 75 says `useLegacyPackaging =
  false`, i.e. not extracted; that would require copying the binary out first].
- Launch:
  1. `socketpair(AF_UNIX, SOCK_SEQPACKET)` in the app.
  2. `posix_spawn("su", ["su", "--mount-master", "-c", "<nativeLibraryDir>/libblazer_rootd.so --fd 3"])`, with the
     child end inherited as fd 3. If inheriting through su is unreliable, the helper can instead `connect()` to an
     abstract socket name that includes a random token passed on the command line [I: whether APatch's su passes extra
     fds through is unknown; the abstract-socket fallback avoids the question].
  3. `--mount-master` matters: the app's own mount namespace has a different `/storage` view. Material Files uses it
     too (`FLAG_MOUNT_MASTER`).
- Handshake: protocol version + the helper's build hash. A mismatch → kill it and refuse.
- Timeouts: 15 s for the launch (same as Material Files). Every request gets a deadline.
- If the socket reaches EOF, the helper is considered dead: mark it down and relaunch on the next call (the same idea
  as `linkToDeath`).

**Protocol** (`blazer-ipc` crate)
- `postcard` or `bincode` framing of `enum Req { Stat{..}, List{..}, OpenRead{..}, OpenWrite{..}, Mkdir, Rename,
  Remove, Copy{job_token}, SetAttrs, Statfs, Watch{..}, Cancel{req_id}, Ping }`, each with a `req_id`.
- The helper serves requests concurrently on a small thread pool. Long operations (`Copy`) send `Progress{req_id,
  delta}` frames and stop on `Cancel{req_id}`.
- **File descriptor passing.** `OpenRead`/`OpenWrite` answer with the open fd over `SCM_RIGHTS`, so the data path
  needs no IPC at all (Material Files pushes every byte through Binder). Caveat [I, must test]: the app's SELinux
  domain must be allowed `fd use` on fds opened by the su domain. If that is denied, switch to a proxied stream
  (`ReadChunk`/`WriteChunk` frames, 1 MiB each). Make the fallback automatic: try `fstat` on the received fd once.
- Listings: the helper returns the same binary listing buffer the JNI layer returns (section 7.5), so a root listing is
  one frame.

**Rust side**
- `RootBackend` implements `Backend` by forwarding.
- `Registry` decides local vs root per call, with a better rule than Material Files: **try local first; on
  EACCES/EPERM, if the strategy is AUTOMATIC, retry through root**, and remember the directory prefix that needed root
  for the session.
- Keep a static allow-list too: `/data`, `/system`, `/vendor`, `/mnt`, … go straight to root, which avoids a failed
  syscall in the common cases.
- `ALWAYS`/`NEVER` stay as user settings.

**What root adds**
- remount (`MS_REMOUNT`, `BLKROSET`; `LocalLinuxFileStore.kt:117-140`)
- `restorecon`: run `/system/bin/restorecon` from the helper, because the file_contexts lookup needs libselinux. Or
  link the NDK-built libselinux [I]. Reading and writing a label is just the `security.selinux` xattr: no libselinux
  needed.
- chown to other uids
- reading `/data/data/<pkg>`.

The helper must never run network backends. It has no credentials and no reason to.

---

## 4. The file-job engine (`filejob/`)

### 4.1 Runtime

- `FileJobService` (`filejob/FileJobService.kt`) is a started service (`START_STICKY`) with
  `Executors.newCachedThreadPool()`: **one thread per job, no limit, no queue**.
  - It keeps a `Map<FileJob, Future>` and holds a Wi-Fi/wake lock while any job runs.
  - Jobs submitted before the service exists are buffered in `pendingJobs`.
  - `cancelJob(id)` = `future.cancel(true)`, i.e. interrupt.
- `FileJob` (`FileJob.kt`): `id = Random().nextInt()` (used for both the notification and the cancel intent). `runOn`
  catches errors: `InterruptedIOException` is a silent cancel; any other exception becomes a toast. The notification
  is always cancelled in `finally`. There is **no persisted state and no resume** after the process dies.
- Notifications:
  - Channel `file_job`, low importance, ongoing, one Cancel action (`FileJobReceiver.kt`, action `cancel` + extra
    `jobId`).
  - `util/ForegroundNotificationManager.kt`: the first job is the foreground notification. When it ends while others
    run, another job's notification is promoted.
  - A dialog asked from a background thread (`app/BackgroundActivityStarter.kt`) starts an activity if the app is
    visible, otherwise posts a high-importance notification that opens the dialog.

### 4.2 Job types (`filejob/FileJobs.kt`; line = class start)

| Job | Line | What it does |
|---|---|---|
| `ArchiveFileJob(sources, archiveFile, format, filter, password)` | 611 | Scan → write the archive; partial output deleted on failure |
| `CopyFileJob(sources, targetDir)` | 733 | Scan → `copyRecursively`. **Extract = a copy whose sources are archive paths** (`isExtract`). Pasting into the source's own parent makes `name (N).ext` (4.5). Plain copy: `copyAttributes = false` (mode and mtime still kept, see 2.1) |
| `MoveFileJob(sources, targetDir)` | 1068 | Phase 1: `rename` each top-level source, no scan. Phase 2: scan only the ones that failed, then `moveRecursively` (below) |
| `DeleteFileJob(paths)` | 943 | Scan → post-order delete. **No trash.** |
| `CreateFileJob(path, isDir)` | 890 | mkdir / create file |
| `RenameFileJob(path, newName)` | 1537 | rename only (ATOMIC_MOVE), no copy fallback |
| `SetFileModeJob(path, mode, recursive, uppercaseX)` | 1852 | chmod. `X` semantics: on non-directories, execute bits are added only where some execute bit already exists. Symlinks are skipped. |
| `SetFileOwnerJob` / `SetFileGroupJob` | 1998 / 1732 | chown/chgrp, recursive option |
| `SetFileSeLinuxContextJob`, `RestoreFileSeLinuxContextJob` | 2121 / 1588 | setfilecon / restorecon, recursive option |
| `OpenFileJob`, `InstallApkJob` | 1473 / 1456 | Copy to `open_cache`, then launch a VIEW or install intent |
| `SaveFileJob(source, target)` | 1711 | Copy with replace |
| `WriteFileJob(file, bytes)` | 2252 | Used by the text editor. **Writes in place: no temp file + rename.** |

**`moveRecursively`**
- `preVisitDirectory`: try `rename` on the directory; on success, skip the subtree. Otherwise `copyForMove` (create the
  directory at the target, with attributes).
- `visitFile`: rename, else `provider.move` (copy + unlink).
- `postVisitDirectory`: remove the now-empty source directory.
- The source is deleted **file by file as each copy finishes**, never at the end.

### 4.3 Scan, then transfer

- `scan(sources)` (l.237): `Files.walkFileTree` with **no FOLLOW_LINKS**. `fileCount++` for every directory and file,
  and `size += attributes.size()`, **including directory `st_size`**.
- Interrupt is checked after each entry.
- A notification goes out every 100 files or every 500 ms ("Scanning N files").
- **`visitFileFailed` rethrows during the scan**, so one unreadable entry aborts the whole job (TODO in the code).
- `TransferInfo` (l.426):
  - `transferredSize += delta`: providers report **deltas**.
  - Each node counts as one file.
  - `skipFile(path)` **reduces the totals** (`fileCount--`, `size -= lstat size`) instead of advancing the done count.
- Timing constants: provider progress interval `PROGRESS_INTERVAL_MILLIS = 200` (l.152); notification throttle
  `NOTIFICATION_INTERVAL_MILLIS = 500` (l.154).
- One file shows "x of y bytes"; several show "item i of N" with a byte-based progress bar (halved until it fits in
  an Int).

### 4.4 Conflicts and errors: `copyOrMove` (l.1184)

The code says it follows Nautilus `copy_move_file`.

1. **Copy into itself** (`target.parent.startsWith(source)`) and **copy over itself** (`source.startsWith(target)`)
   → a dialog: Skip (with "all") or Cancel. These are **path-prefix** checks.
2. Every attempt uses NOFOLLOW, `COPY_ATTRIBUTES` if requested, `REPLACE_EXISTING` once chosen, and
   `ProgressCopyOption(200 ms)`.
3. On `FileAlreadyExistsException`:
   - Load both `FileItem`s.
   - A file onto a directory → error.
   - Both directories → this is a "merge" question.
   - Check the sticky flags first: `merge`, `replace`, `skipMerge`, `skipReplace`.
   - Otherwise show the conflict dialog (`showConflictDialog`, l.547). It displays icon, thumbnail, mtime and size for
     both sides, and a rename field prefilled with the target name.
4. Conflict answers (`FileJobConflictAction`):

   | Answer | Effect |
   |---|---|
   | `MERGE_OR_REPLACE` | With "all", set the sticky flag. Merge = count the directory as done and continue into it; replace = retry with REPLACE_EXISTING. |
   | `RENAME(name)` | Retry with `target.resolveSibling(name)`. "All" is not possible. |
   | `SKIP` | With "all", set skipMerge/skipReplace |
   | `CANCEL` | Abort the job |
   | `CANCELED` (dismissed / back) | Skip this item only |

   - There is **no automatic "keep both"** in the conflict dialog.
   - Replace = the provider deletes the target first, then writes. The **old file is gone if the copy fails**.
5. `InvalidFileNameException` → rethrown (the prompt is a TODO).
6. Any other IOException:
   - `skipCopyMoveError` set → skip.
   - `UserActionRequiredException` → launch its intent and wait; if granted, retry (SAF grant, archive password).
   - Otherwise the error dialog:

     | Button | Action |
     |---|---|
     | Retry | POSITIVE |
     | Skip (+ all) | NEGATIVE |
     | Cancel job | NEUTRAL |
     | Dismissed | Skip |

   - `ReadOnlyFileSystemException` on a Linux path on a read-only mount → an extra **Remount** button
     (`FileJobErrorViewModel.remount`).
7. The sticky "all" flags live in `ActionAllInfo` (l.595), per job:
   `skipCopyMoveIntoItself, skipCopyMoveOverItself, merge, replace, skipMerge, skipReplace, skipCopyMoveError,
   skipDeleteError, skipRestoreSeLinuxContextError, skipSetGroupError, skipSetOwnerError, skipSetModeError,
   skipSetSeLinuxContextError`. There is no "retry all".
8. **Blocking on the UI** (`showErrorDialog` l.500, `showConflictDialog` l.547, `showUserAction` l.485):
   - The worker calls `runBlocking { suspendCoroutine { startActivity(dialog with RemoteCallback listener) } }`.
   - The dialog guarantees exactly one answer: dismiss and finish both report `CANCELED`.
   - An interrupt while the worker waits → `InterruptedIOException`, so Cancel in the notification frees a job that is
     waiting for an answer.

### 4.5 Duplicate naming ("paste here" into the same directory)

`getTargetPathForDuplicate` (l.795):
- Insert ` (N)` before the extension. A known compression suffix `bz bz2 gz sit xz Z` keeps the second extension too,
  so `a.tar.gz` → `a (1).tar.gz` (`util/PathName.kt:43`, `util/BytePathName.kt:50`).
- An existing ` (N)` is parsed and incremented.
- Keep incrementing until the name does not exist (NOFOLLOW). Byte-based.

### 4.6 Cancel and partial state

- Cancel = interrupt. Checks run after each walk entry, after each 8 KiB `sendfile`, and after each `copyTo` buffer.
  `Thread.interrupted()` clears the flag, so every catch site rethrows `InterruptedIOException`.
- Partial *file*: deleted (Linux copy, foreign copy, archive output). Finished files and created directories stay.
  **A cancelled move leaves the tree split between source and target.** No rollback.
- Media scan: done by the Linux provider on each operation, not by the job (2.1).

---

## 5. Listing, sorting, search, MIME, directory size

**Listing** (`filelist/FileListLiveData.kt`)
- Runs on the AsyncTask pool: `newDirectoryStream`, then **`loadFileItem()` for each entry** (`file/FileItem.kt:44-70`):
  - collation key
  - `lstat`
  - `isHidden`
  - for links: `readlink` + `stat`
  - MIME guess
- An entry that fails is **silently dropped** (TODO).
- States: `Loading(prev)` → `Success(list)` / `Failure(prev, e)`. A reload cancels the previous load.
- Hidden files are filtered in the UI (`FileListFragment.kt:735-738`, setting `FILE_LIST_SHOW_HIDDEN_FILES`).

**`FileItem` fields** (this is the de-facto listing record): `path`, `nameCollationKey`,
`attributesNoFollowLinks`, `symbolicLinkTarget?`, `symbolicLinkTargetAttributes?` (null = broken link), `isHidden`,
`mimeType`. The effective attributes are the target's if it is a link, else the lstat result.

**Watching**: `PathObserver` → `observe(path, 1000 ms)`, a full reload on change. Changes that arrive while the
screen is inactive reload on resume.

**Sorting** (`filelist/FileSortOptions.kt`)
1. If "directories first": directories first. This uses the *effective* attributes, so **a symlink to a directory
   counts as a directory**.
2. Primary key:
   - NAME: none (only the chain below).
   - TYPE: extension, case-insensitive; directories have `""`.
   - SIZE.
   - LAST_MODIFIED.
3. Then names starting with `.` or `#` sort **after** the others (Nautilus does the same).
4. Then the name collation key.
5. DESCENDING reverses the whole chain built so far; directories-first is added after the reverse, so it is unaffected.
- Search results are **not sorted**: they keep arrival order.
- Sort options: global setting plus a per-path override (`filelist/FileViewSortPathSpecificLiveData.kt`).

**Name collation key** (`filelist/CollatorFileNameExtensions.kt`)
- A port of GLib `g_utf8_collate_key_for_filename`.
- Text segments go through the default-locale `java.text.Collator`.
- `.` and digit runs get sentinel bytes: a digit run is written as `\1\1\1\2`, then one `:` for each digit after the
  first, then the digits with leading zeros removed; the leading-zero count is appended at the end to break ties.
- Keys are compared bytewise. The result is natural order: `file2 < file10`, `01` vs `1` tie-broken.

**Search**
- UI: `filelist/SearchFileListLiveData.kt` → `path.search(query, 500 ms)`.
  - Each batch is turned into `FileItem`s, and the **whole growing list is re-posted** each time (O(n²) copying).
  - Cancel = interrupt.
- Backend: `provider/common/WalkFileTreeSearchable.kt`, the same for all backends; nothing searches on the server.
  - The first level is listed completely, then each child directory is walked depth-first with
    **`FOLLOW_LINKS`**, unlimited depth.
  - Loops are caught by the JDK's `FileSystemLoopException`, logged, and walking continues.
  - Match: `fileName.contains(query, ignoreCase = true)`. No glob, regex or content search. The root itself is
    excluded.
  - Errors are logged and skipped. Batches go out every interval, then the rest at the end.
  - Under root, the listener crosses Binder as `ParcelablePathListConsumer`.

**MIME** (`provider/common/AndroidFileTypeDetector.kt`, `file/MimeTypeConversionExtensions.kt`): **extension only,
no content sniffing.** Order:
1. POSIX special types → `inode/chardevice|blockdevice|fifo|symlink|socket`.
2. Directory → `vnd.android.document/directory`.
3. The MIME reported by the provider (document/content).
4. The **last** extension, lowercased (`util/PathName.kt:40-41`), looked up in a small override map
   (`MimeTypeConversionExtensions.kt:27-58`), then the 1600-entry generated table (`compat/MimeTypeMapCompat.kt`,
   generated by `mime/generate-code.sh` from `mime/android.extensions`), then the platform `MimeTypeMap`.
5. Otherwise `application/octet-stream`.
- `intentType` widens the type so other apps' filters match (json/js/yaml/sh → `text/…`, octet-stream → `*/*`).
- The icon comes from a 22-value enum (`file/MimeTypeIcon.kt`); `isImage`/`isAudio`/`isVideo` are derived from the
  icon.

**Directory size** (`fileproperties/basic/FilePropertiesBasicTabFragment.kt:108-175`)
- `walkFileTree` without following links. Counts every entry except the root and adds `size()`, including
  directories.
- **Apparent size**, not `st_blocks`. Hardlinks are counted again each time.
- UI update every 200 ms. Cancel = `TERMINATE`.

**Checksums** (`fileproperties/checksum/ChecksumInfoLiveData.kt`): one pass with an 8 KiB buffer computes CRC32, MD5,
SHA-1, SHA-256 and SHA-512 together.

---

## 6. The Rust / Kotlin split

| Area | Where | Why |
|---|---|---|
| Local POSIX ops: stat, list, copy, move, delete, chmod/chown, times, xattr, SELinux label as xattr, statfs, mount table, inotify | **Rust** | Plain syscalls (rustix) |
| Root helper + IPC | **Rust** | Same code as local; su + a socket |
| Archives: index, read, extract, create | **Rust** | Pure-Rust crates, plus optional C libarchive |
| SMB, SFTP, FTP(S), WebDAV clients, connection pools, server-side copy | **Rust** | Pure-Rust crates (7.6) |
| Job engine: scan, transfer, conflict state machine, progress, cancel, duplicate naming | **Rust** | Pure logic |
| Search walk, matching, sort keys, natural collation, hidden filter, directory size, checksums | **Rust** | Pure logic (collation via ICU4X, 7.6) |
| MIME by extension + magic sniffing, icon class | **Rust** | Data tables |
| Credential storage | **Rust stores blobs; Kotlin owns the key** | Android Keystore is Kotlin-only. Kotlin unwraps a key at start and hands it to Rust, or Kotlin encrypts and decrypts the credential blobs. |
| SAF document trees (`DocumentsContract`, ContentResolver, cursors, `EXTRA_LOADING`, persisted grants, the ExternalStorageProvider `Android/data` hack) | **Kotlin** | Framework objects and Binder to other apps |
| Single `content://` URIs (VIEW/SEND input) | **Kotlin** | ContentResolver |
| Storage volume discovery + mount broadcasts | **Kotlin** → pushes the list to Rust | `StorageManager` |
| Notifications, foreground service, dialogs, intents, app ops / grants | **Kotlin** | Framework |
| MediaStore / media scanner after changes | **Kotlin**, fed by Rust | `MediaScannerConnection.scanFile(String[])`; Rust returns the changed paths in batches |
| Serving files to other apps (our own FileProvider / DocumentsProvider, `openProxyFileDescriptor`) | **Kotlin** shell, **Rust** reads | The proxy callback calls a Rust `read_at(handle, off, len)` per chunk (a crossing per chunk is unavoidable here; use ≥256 KiB chunks) |

### How the Kotlin backends join the same job engine

- Register a **`HostBackend`** in Rust: `Location::Host { tree: u32, path }`. It implements `Backend` by calling
  Kotlin through **one JNI upcall interface, `HostOps`**. The calls are **per file or per directory, never per
  chunk**:

  ```
  list(tree, path) -> ListingBuffer   // Kotlin packs the cursor into the same binary format
  stat(tree, path) -> EntryRecord
  open(tree, path, mode "r"|"w"|"wt"|"rw") -> fd   // ParcelFileDescriptor.detachFd(); Rust owns + closes it
  create(tree, parent, name, mime, is_dir) -> (actual_name)  // provider may rename
  rename(tree, path, new_name) -> actual_name
  delete(tree, path)
  copy_document(tree, src, dst_parent) / move_document(...) -> Unsupported | Done   // native fast path
  ```

- **Byte copies run in Rust on the raw fd**, so the job engine's progress, cancel, error and conflict handling is
  identical to the local case. Only the metadata calls cross JNI.
- The document-ID cache (name → docId, per tree) lives in Kotlin next to the cursors. It is invalidated by the app's
  own changes **and** by the ContentObserver; Material Files never does the second.
- `copyDocument`/`moveDocument` have no progress and cannot be cancelled: report one progress step at the end and set
  `cancellable = false` in the snapshot while they run.
- Permission prompts (SAF grant, archive password) become `Question::UserAction { kind, payload }` in the job
  protocol (7.4). Kotlin runs the intent and answers.
- Upcalls happen on engine worker threads: attach them once to the JVM (`AttachCurrentThreadAsDaemon`) and cache the
  `GlobalRef`s and method IDs.

---

## 7. Proposed Rust design

### 7.1 Workspace

```
rust/
  crates/
    fs-types/      Location, BPath, Stat, FileKind, FsError, Caps, wire encode/decode (no deps beyond std)
    fs-backend/    Backend trait, Registry (RootSpec -> Arc<dyn Backend>), OpCtx/CancelToken, generic copy/move fallbacks
    fs-local/      LocalBackend (rustix), inotify watcher, mount table, statfs, xattr/SELinux label
    fs-archive/    ArchiveBackend: index, entry readers, writers (zip/tar/7z + optional libarchive feature)
    fs-net/        smb, sftp, ftp, webdav backends, one shared tokio runtime, credential provider trait
    fs-ipc/        root helper protocol (postcard frames, SCM_RIGHTS)
    fs-rootd/      bin: the su helper (links fs-local + fs-archive + fs-ipc)
    fs-jobs/       job engine: specs, scanner, transfer, conflict machine, progress snapshots, dup naming
    fs-query/      listing assembly, sorting (ICU4X collator + GLib-style natural key), search, dir size, checksums, MIME
    fs-jni/        cdylib libblazer_fs_core.so: JNI exports, HostBackend (upcalls), buffers
```

Every crate except `fs-jni` and `fs-rootd` builds and tests on the Linux host. `fs-local` tests run against tmpfs,
ext4 and a loop-mounted f2fs image with casefold, if comrade allows it.

### 7.2 Path and URI model

```rust
pub struct BPath(Vec<Vec<u8>>);            // absolute, normalized segments; no NUL, no '/', no "."/".." after normalize
pub enum RootSpec {                          // identifies one backend *instance*
    Local,                                   // "/" (strategy decides local vs root per call)
    Archive { outer: Box<Location> },        // nesting allowed in the model; UI may forbid nested browsing (MF does)
    Smb  { host: String, port: u16, user: String, domain: Option<String> },
    Sftp { host: String, port: u16, user: String },
    Ftp  { tls: FtpTls /*None|Implicit|Explicit*/, host: String, port: u16, user: String,
           passive: bool, encoding: Encoding },
    Dav  { tls: bool, host: String, port: u16, user: String, base: BPath },
    Host { tree: u32 },                      // Kotlin-owned SAF tree / content URI, opaque id
}
pub struct Location { pub root: RootSpec, pub path: BPath }
```

**Rules**
- Credentials never go in the URI (same as Material Files). `RootSpec` equality decides connection reuse.
- Paths are **bytes end to end**. Kotlin receives them as bytes plus a lossy UTF-8 display string. Never round-trip a
  name through `String`: a name with invalid UTF-8 must still copy, rename and delete correctly.

**Text form** (for bookmarks, intents and logs)

| Form | Notes |
|---|---|
| `file:///abs/path` | Bytes percent-encoded |
| `archive:<percent-encoded outer URI>!/inner/path` | Simpler than MF's `archive:///<uri>?<inner>` |
| `smb://[domain;]user@host[:port]/share/path` | `;` is the smb-URI convention for the domain |
| `sftp://user@host[:port]/path` | |
| `ftp\|ftps\|ftpes://user@host[:port]/path?mode=passive&enc=utf-8` | |
| `dav\|davs://user@host[:port]/base/path` | |
| `host://<tree-id>/path` | Internal only. The persisted form is the SAF tree URI, which Kotlin maps back to an id. |

`Registry::get(&RootSpec) -> Arc<dyn Backend>` creates backend instances lazily and drops idle network instances
after a timeout (the FTP pool's missing feature).

### 7.3 Backend trait

The trait is synchronous and blocking. Engine threads and JNI threads call it. Network implementations `block_on`
their own runtime, with `tokio::select!` against the cancel token and a deadline.

```rust
pub struct OpCtx<'a> { pub cancel: &'a CancelToken, pub deadline: Option<Instant> }

bitflags! { pub struct Caps: u32 {
    SYMLINKS, HARDLINKS, POSIX_MODE, OWNERSHIP, XATTR, SELINUX,
    SET_MTIME, SET_ATIME,            // WebDAV: neither; FTP: MTIME only if MFMT; SFTP: both-or-nothing
    RANDOM_READ, RANDOM_WRITE, TRUNCATE_NONZERO,
    RENAME_REPLACES,                 // SMB yes, SFTP no, WebDAV MOVE overwrite=false, local yes
    RENAME_NOREPLACE,                // local renameat2 RENAME_NOREPLACE when FS supports it
    SERVER_COPY,                     // SMB same session, SAF copyDocument, local reflink/copy_file_range
    NATIVE_WATCH,                    // local inotify, SMB CHANGE_NOTIFY
    CASE_INSENSITIVE,                // /storage/emulated, /data/media casefold dirs, SMB, often WebDAV
    READ_ONLY,                       // archives
}}

pub trait Backend: Send + Sync {
    fn caps(&self, at: &BPath) -> Caps;                       // per path: casefold/ro differ per mount/dir
    fn stat(&self, p: &BPath, follow: bool, cx: &OpCtx) -> Result<Stat>;
    /// Streams entries; each carries a full Stat when the protocol gives it (all network backends, archives).
    /// LocalBackend fills it via fstatat(dirfd, name, AT_SYMLINK_NOFOLLOW) (statx where available).
    fn list(&self, dir: &BPath, cx: &OpCtx, sink: &mut dyn FnMut(DirEntry) -> ControlFlow<()>) -> Result<()>;
    fn read_link(&self, p: &BPath, cx: &OpCtx) -> Result<Vec<u8>>;
    fn open_read(&self, p: &BPath, cx: &OpCtx) -> Result<Box<dyn ReadHandle>>;   // Read + optional read_at/seek
    fn open_write(&self, p: &BPath, o: WriteOpts, cx: &OpCtx) -> Result<Box<dyn WriteHandle>>;
        // WriteOpts { create: Create::{Never, IfMissing, Exclusive}, truncate, append, mode: Option<u32> }
        // WriteHandle: Write + finish(self) -> Result<()>  (finish = fsync/complete PUT/STOR; drop without finish = abort)
    fn mkdir(&self, p: &BPath, mode: Option<u32>, cx: &OpCtx) -> Result<()>;
    fn remove(&self, p: &BPath, is_dir: bool, cx: &OpCtx) -> Result<()>;      // never recursive
    fn rename(&self, from: &BPath, to: &BPath, f: RenameFlags, cx: &OpCtx) -> Result<()>;
        // RenameFlags { no_replace }. Err(FsError::CrossDevice) => caller falls back to copy+remove
    fn copy_native(&self, from: &BPath, to: &BPath, o: &CopyOpts, cx: &OpCtx, prog: &dyn Fn(u64))
        -> Result<NativeCopy> { Ok(NativeCopy::Unsupported) }                 // NativeCopy::{Done, Unsupported}
    fn set_attrs(&self, p: &BPath, a: &SetAttrs, follow: bool, cx: &OpCtx) -> Result<()>;
        // SetAttrs { mtime, atime: Option<TimeSpec>, mode, uid, gid: Option<u32>, selinux: Option<Vec<u8>>, xattrs: Vec<(name,value)> }
    fn symlink(&self, target: &[u8], link: &BPath, cx: &OpCtx) -> Result<()> { Err(FsError::NotSupported) }
    fn hard_link(&self, existing: &BPath, link: &BPath, cx: &OpCtx) -> Result<()> { Err(FsError::NotSupported) }
    fn statfs(&self, p: &BPath, cx: &OpCtx) -> Result<FsInfo> { Err(FsError::NotSupported) }
    fn watch(&self, dir: &BPath, tx: WatchSink) -> Result<Box<dyn WatchGuard>> { Err(FsError::NotSupported) }
    fn file_key(&self, s: &Stat) -> Option<FileKey> { s.key }               // (dev, ino) local; fileId SMB; None otherwise
    fn refresh(&self, dir: Option<&BPath>) {}                                  // archive re-index, SAF cache drop
}
```

**`Stat`**

```
kind: Unknown|Dir|File|Symlink|Fifo|Socket|Chr|Blk
size: u64                // logical size
blocks: Option<u64>      // st_blocks*512
mode: Option<u32>
uid, gid: Option<u32>
mtime_ns, atime_ns, btime_ns, ctime_ns: Option<i64>
key: Option<FileKey>
nlink: Option<u32>
flags: encrypted (archive), dav_redirect, has_thumbnail (SAF)
selinux: Option<Vec<u8>>  // only when asked for
mime_hint: Option<String> // SAF / content report it
```

**`FsError`**
- Variants: `NotFound, Exists, NotDir, IsDir, NotEmpty, AccessDenied, ReadOnly, CrossDevice, InvalidName, Loop,
  NoSpace, NotSupported, PasswordRequired, AuthFailed, HostKeyUnknown{fingerprint}, Timeout, Interrupted,
  Disconnected, Protocol(String), Io{errno}`.
- Each carries `path`, `other` and the source message.
- `Interrupted` is the one cancel signal.
- Ambiguous protocol codes (FTP 550, WebDAV 409) resolve by **stat-ing after the failure**, not by guessing.

**Generic layer in `fs-backend`** (the Rust counterpart of `PathExtensions`/`ForeignCopyMove`)

```rust
fn copy_node(src: (&dyn Backend, &BPath), dst: (&dyn Backend, &BPath), o: &CopyOpts, cx: &OpCtx, prog) -> Result<()>;
fn move_node(...) -> Result<()>;   // rename, else copy+fsync+remove with undo
```

`copy_node` handles a single node: file, directory (mkdir only), symlink or special file. The job engine does the
recursion, as in Material Files.

**`LocalBackend` specifics**
- `openat2`/`openat` with `O_NOFOLLOW` where needed.
- Directory reads with `getdents64` (`rustix::fs::Dir`), using `d_type` and `fstatat` relative to the dir fd.
- **File copy order**:
  1. `ioctl(FICLONE)` (works on btrfs on host tests, not on f2fs [I]).
  2. `copy_file_range` in 8–64 MiB steps, checking cancel between steps.
  3. On EXDEV/EINVAL/ENOSYS: `sendfile`.
  4. Then `read`/`write` with a 1 MiB buffer.
  - `fsync` the target before reporting success **when the job deletes the source afterwards** (move) or replaces a
    file.
- **Replace** = write `.<name>.blazer-tmp-<rand>` in the target directory, then `renameat(tmp → target)`. Never
  delete the target first.
- **Case-only rename**: if `from` and `to` differ only in case and the stat keys match, use rename via a temp name
  (`a` → `.tmp` → `A`), or plain `rename` (works on casefold ext4/f2fs [I]). Never short-circuit as "same file".
- Use `renameat2(RENAME_NOREPLACE)` to implement "no replace" without a race. On `EINVAL` (FUSE / unsupported)
  fall back to `lstat` + `rename`.

### 7.4 Job engine API (`fs-jobs`, exported through JNI)

```rust
pub enum JobSpec {                                  // JSON across JNI (rare, small, debuggable)
    Copy   { sources: Vec<Location>, target_dir: Location, preserve: Preserve /*Basic|All*/ },
    Move   { sources: Vec<Location>, target_dir: Location },
    Extract{ sources: Vec<Location>, target_dir: Location },            // = Copy from archive roots; distinct for UI text
    Compress { sources: Vec<Location>, output: Location, format: ArcFormat, password: Option<Secret> },
    Delete { paths: Vec<Location> },
    Rename { path: Location, new_name: Vec<u8> },
    Mkdir  { path: Location }, CreateFile { path: Location },
    SetMode{ path: Location, mode: u32, recursive: bool, cap_x: bool },
    SetOwner { path: Location, uid: Option<u32>, gid: Option<u32>, recursive: bool },
    SetSeLinux { path: Location, ctx: Option<Vec<u8>> /*None = restorecon*/, recursive: bool },
    DirSize { path: Location },                     // also a job: same progress/cancel plumbing
    Checksum { path: Location, algos: Vec<Algo> },
    Search  { root: Location, query: Query },       // results via result buffer, not progress
}

pub struct JobEngine { /* bounded queue, N workers (default 2), per-backend concurrency limits */ }
impl JobEngine {
    pub fn submit(&self, spec: JobSpec) -> JobId;                    // u64, monotonic
    pub fn snapshot_all(&self, out: &mut Vec<u8>);                   // all live jobs, fixed records (7.5.2)
    pub fn question(&self, id: JobId) -> Option<QuestionBuf>;        // detail for a job in AwaitingAnswer
    pub fn answer(&self, id: JobId, q: QuestionId, a: Answer) -> Result<()>;
    pub fn cancel(&self, id: JobId);                                 // sets token AND wakes a parked worker
    pub fn pause(&self, id: JobId); pub fn resume(&self, id: JobId); // between nodes/chunks only
    pub fn take_results(&self, id: JobId, out: &mut Vec<u8>) -> bool; // search hits, checksums, changed-paths batch
    pub fn forget(&self, id: JobId);                                 // after Kotlin has shown the final state
}
pub enum Answer {
    Replace{all: bool}, Merge{all: bool}, Skip{all: bool}, Rename{name: Vec<u8>}, KeepBoth{all: bool},
    Retry, Cancel, UserActionDone{ok: bool}, Remount,
}
```

**Engine rules**
- **State machine**: `Queued → Scanning → Running ⇄ AwaitingAnswer → Done | Failed | Cancelled`. Pause and resume
  are separate (`paused` flag, checked at the same points as cancel).
- **Scan**: `lstat` walk, no following of links. Count *regular-file bytes* only, and nodes separately (see the
  decision in 8). Scan errors go through the same Retry / Skip / Skip-all question; they do not abort.
- **Transfer**: recursion as in Material Files (per node `copy_node`; move = per-directory rename attempt, else copy
  then remove each source file after its copy is fsynced, remove directories post-order).
  - Before starting: the "into itself / over itself" check by **`FileKey` walk of the target's ancestors**, falling
    back to path prefixes only when keys are unavailable.
- **Conflicts**: the same rules and sticky "all" flags as `ActionAllInfo` (4.4), plus a `KeepBoth` answer that uses
  the duplicate-naming rule from 4.5. Merge applies only to dir-onto-dir; file-onto-dir and dir-onto-file are errors
  with Skip / Rename.
- **Asking a question**:
  1. The worker stores a `Question { id, kind, src: Stat, dst: Option<Stat>, error: Option<FsError>,
     suggested_name }`.
  2. It sets state = AwaitingAnswer, bumps the snapshot sequence, and parks on a `Condvar` or channel.
  3. `answer` or `cancel` wakes it.
  4. No timeout: the question waits until answered, like Material Files.
- **Progress**:
  - The worker updates `AtomicU64`s (`bytes_done`, `files_done`, …) and a `seq` counter, at most every 100 ms or every
    1 MiB.
  - `snapshot_all` copies them into the fixed record (a seqlock pattern: read `seq`, copy, re-read `seq`, retry if it
    changed).
  - Kotlin polls every 250–500 ms while any job is alive, renders notifications and UI, and stops polling when idle.
- **Cancel**: `CancelToken(Arc<AtomicBool>)`, checked after every walk entry and every copy step; network ops
  `select!` on it. A cancelled job deletes the **partial current file only** (or the temp file for a replace) and
  reports `Cancelled` with the counts reached.
- **Changed paths**: every created, removed or renamed local path under a StorageVolume goes into a per-job batch.
  Kotlin drains it (`take_results`) and calls the media scanner with up to 500 paths per call [I: batch size is a
  guess].
- **Concurrency**: at most 2 running jobs by default, plus a per-backend limit (e.g. one transfer per FTP server,
  four per SMB session). Delete and rename jobs skip the queue.

### 7.5 Wire formats across JNI

Everything is little-endian. The buffer is a `java.nio.ByteBuffer` from `NewDirectByteBuffer` over Rust memory, kept
alive by a handle until `release(handle)`, or a `byte[]` copy for small results. Kotlin reads it with absolute
`getInt`/`getLong`; it builds no objects except the names that are actually displayed.

**7.5.1 Listing** (`list_dir(location, sort, flags) -> handle`, `resort(handle, sort, show_hidden) -> u32[]`)

Header (32 bytes):

| Offset | Type | Field |
|---|---|---|
| 0 | u32 | magic `'BLS1'` |
| 4 | u16 | version |
| 6 | u16 | flags (`partial`, `from_cache`, `case_insensitive_dir`) |
| 8 | u32 | entry_count |
| 12 | u32 | entry_stride (= 96) |
| 16 | u32 | arena_off |
| 20 | u32 | arena_len |
| 24 | u32 | order_off (u32[entry_count] sorted, hidden filtered) |
| 28 | u32 | order_count |

The header is followed by the error records for entries that could not be stat-ed. They are *not* dropped as in
Material Files: they appear as entries with `kind = Unknown` and `ERR` set.

Entry (96 bytes):

| Offset | Type | Field |
|---|---|---|
| 0 | u32 | name_off (arena) |
| 4 | u32 | name_len (raw bytes) |
| 8 | u32 | link_off (0xFFFFFFFF = none) |
| 12 | u32 | link_len |
| 16 | u8 | kind (own) |
| 17 | u8 | target_kind (effective kind after following; 0 = broken link) |
| 18 | u16 | flags (below) |
| 20 | u32 | mode (0xFFFFFFFF = unknown) |
| 24 | u32 | uid |
| 28 | u32 | gid (0xFFFFFFFF = unknown) |
| 32 | u64 | size (effective: target's size for links) |
| 40 | i64 | mtime_ns (i64::MIN = unknown) |
| 48 | i64 | atime_ns |
| 56 | i64 | btime_ns |
| 64 | u64 | key_a (dev or provider id) |
| 72 | u64 | key_b (ino / fileId) |
| 80 | u32 | mime_id (index into a MIME string table fetched once with `mime_table()`) |
| 84 | u32 | ext_off (offset of the extension inside the name, for TYPE sort/UI) |
| 88 | u64 | blocks (0xFFFF… = unknown) |

Flags: `HIDDEN, UNIMPORTANT_PREFIX, ENCRYPTED, HAS_THUMBNAIL, NAME_NOT_UTF8, ERR, IS_MOUNTPOINT, APP_DATA_DIR`.

- An optional uid → name table at the end of the arena lets the properties screen show owner names without one
  `getpwuid` per entry.
- Sort keys stay in Rust. The listing is cached by handle, so changing the sort or the hidden toggle costs one
  `resort` call returning a new order array, with no re-listing.
- Sort semantics are exactly section 5 (directories-first on the effective kind, the unimportant-prefix rule, collation
  key, reverse except directories-first). Collation: ICU4X `icu_collator` with the device locale passed in from
  Kotlin, plus the GLib digit/dot sentinels from `CollatorFileNameExtensions.kt`.
- **Watch**: `watch(handle) → watch_id`. Rust coalesces events for 250–1000 ms and then **re-lists in Rust and sends
  a diff**: `{added: [entry records], removed: [name], changed: [entry records]}` in the same format. Kotlin is told
  through one upcall `onDirChanged(watch_id)` and pulls the diff. This does better than Material Files' full reload.

**7.5.2 Job snapshot** (`snapshot_all() -> byte[]`, 128 bytes per job)

| Offset | Type | Field |
|---|---|---|
| 0 | u64 | job_id |
| 8 | u64 | seq |
| 16 | u8 | kind |
| 17 | u8 | state |
| 18 | u8 | phase (scan / transfer / cleanup) |
| 19 | u8 | flags (`cancellable, paused, has_question, has_results, indeterminate`) |
| 20 | u32 | question_id |
| 24 | u64 | files_total |
| 32 | u64 | files_done |
| 40 | u64 | bytes_total |
| 48 | u64 | bytes_done |
| 56 | u64 | skipped |
| 64 | u64 | errors |
| 72 | u64 | started_ms |
| 80 | u64 | rate_bps (EWMA) |
| 88 | u32 | current_name_off |
| 92 | u32 | current_name_len (into a trailing arena) |
| 96 | i32 | last_error_code |
| 100 | [u8; 28] | reserved |

**7.5.3 Question** (`question(job_id) -> byte[]`): `question_id u32, kind u8 (Conflict | IntoItself | OverItself |
Error | UserAction), allowed_answers u16 bitmask, src entry record (96 B), dst entry record (96 B or zeroed),
error code + message (len-prefixed UTF-8), suggested_name (len-prefixed bytes), action_payload (len-prefixed, e.g.
archive path for the password prompt)`.

**7.5.4 Job spec in**: UTF-8 JSON. Bytes inside it are base64 (paths, names). One schema, versioned; reject unknown
fields.

### 7.6 Crates per backend

| Area | Crate | Why | Native / C? |
|---|---|---|---|
| Syscalls | `rustix` (fs, process, mount features) + `libc` for gaps | Typed: `openat`, `statx`, `getdents` (`Dir`), `copy_file_range`, `sendfile`, `renameat_with`, xattrs, inotify, `statvfs`, `ioctl` FICLONE | no |
| Users / groups | `libc::getpwuid_r`/`getgrgid_r` (bionic computes `u0_aNNN`) + an LRU cache | MF does one lookup per stat, uncached | no |
| Mount table | parse `/proc/self/mountinfo` yourself (need `casefold`? → no, use FS flags via `ioctl(FS_IOC_GETFLAGS)`, `FS_CASEFOLD_FL` [I]) | Detect casefold, ro and FUSE | no |
| Walk | own walker over `fs-backend::list` + `rayon` only for local dir-size and search | One walker for all backends; rayon pays off on local only | no |
| Search match | `memchr::memmem` (substring), `regex` (bytes API), `globset` | Byte names, case folding via `unicase`/simple ASCII+Unicode lowercase | no |
| Collation | `icu_collator` (ICU4X 2.x, `compiled_data`) | Locale-correct, matches `java.text.Collator` closely enough [I: check data size, a few MB] | no |
| MIME | own table generated from `mime/android.extensions` (data, not MF code) + `infer` for magic sniffing of unknown/`octet-stream` | MF is extension-only; sniffing helps files without an extension | no |
| Zip | `zip` (2.x, features `aes-crypto`, `deflate`, `bzip2`, `zstd`, `lzma`, `deflate64`) | Read + write + AES, random access by central directory | `zstd` → `zstd-sys` (C, builds with cargo-ndk `cc`); bzip2 pure Rust in recent `bzip2` (libbz2-rs-sys) [I: check feature] |
| Tar | `tar` + `flate2` (rust backend `miniz_oxide`) + `xz` via `liblzma` (C, `cc`-built) or `lzma-rust2` (pure) | tar.gz / tar.xz / tar.zst | liblzma: C |
| 7z | `sevenz-rust2` | Pure Rust, AES, solid blocks | no |
| RAR / ISO / cpio / rpm / deb / cab / lha | optional feature `libarchive` via `compress-tools` or own `-sys` | Parity with MF's "read everything" | **C: libarchive + zlib/bz2/lzma/zstd/openssl-or-mbedtls, cross-compile with NDK; the expensive one** |
| RAR only (alternative) | `unrar` crate | Smaller than libarchive | **C++ (UnRAR source, non-free licence)** |
| SMB2/3 | `smb` (smb-rs, pure Rust, async; check `sync` feature) | No libsmbclient. Need: compound requests, CHANGE_NOTIFY, server-side copy (FSCTL_SRV_COPYCHUNK) [I: verify the crate exposes copychunk + notify] | no |
| SMB fallback | `pavao` | Mature | **C: libsmbclient (Samba), heavy cross-compile; avoid** |
| SFTP | `russh` + `russh-sftp` + `russh-keys` | Pure Rust, async, keys incl. OpenSSH format; host-key callback where TOFU known_hosts goes | `ring`/`aws-lc-rs` backend: prefer `ring` (C/asm, but builds with plain `cc` for Android) |
| SFTP alternative | `ssh2` | Mature | **C: libssh2 + OpenSSL** |
| FTP/FTPS | `suppaftp` (feature `rustls`, sync or async) | MLSD/MLST, FEAT, REST, MFMT, implicit and explicit TLS | no (with `ring`) |
| WebDAV | `reqwest` (rustls, http2, cookies, stream) + `quick-xml` for PROPFIND/multistatus; write the DAV verbs yourself (≈300 lines) | `reqwest_dav` exists but is thin; own code controls redirects-as-links, Range GET, PATCH probes | no |
| TLS roots | `rustls-platform-verifier` (Android: needs JNI init with a Context) or load `/apex/com.android.conscrypt/cacerts` + `/data/misc/user/0/cacerts-added` | Use the system trust store, including user CAs | no; the JNI init is Kotlin glue |
| Async runtime | `tokio` (rt-multi-thread, 2 workers), used *inside* `fs-net` only | russh, smb and reqwest are async | no |
| Root IPC | `postcard` + `serde`, `rustix::net` for `SCM_RIGHTS` | Small, no schema compiler | no |
| JNI | `jni` 0.21 | Standard | no |
| Hashing | `crc32fast`, `md-5`, `sha1`, `sha2`, `blake3` | One pass, many digests, with a 1 MiB buffer | blake3 has asm, builds with `cc` |
| Credential crypto | `chacha20poly1305` with a key from Kotlin (Android Keystore wraps it) | MF stores passwords in plain text | no |
| Errors / sync | `thiserror`, `parking_lot`, `crossbeam-channel`, `bitflags` | Standard | no |

- **Not used:** io_uring (blocked by seccomp for apps).
- `statx` and `copy_file_range` are in the Android app seccomp allow-list [I: both are bionic syscalls with libc
  wrappers since API 30/28; check on the device with a tiny test before relying on them, and keep the `fstatat` and
  `sendfile` fallbacks].

**C-library summary for aarch64-linux-android cross-compiling**
- Small: `zstd-sys`, `liblzma`, `ring`, `blake3`. These are `cc`-crate builds that work with cargo-ndk.
- Large, optional, or avoid: libarchive (if the `libarchive` feature is on), libsmbclient (pavao, avoid),
  libssh2 + OpenSSL (avoid), UnRAR (C++).

### 7.7 Device facts that change the local backend (check before coding)

All [I] and to be measured on blazer:
1. **FUSE vs lower FS.** `/storage/emulated/0` is FUSE (MediaProvider). `/data/media/0` is the f2fs/ext4 lower file
   system. Direct `/data/media` access needs the right SELinux domain: a platform-signed priv-app runs as
   `platform_app` or `priv_app`, and whether that domain may open `media_rw_data_file` is not given. Check
   `ls -Z /data/media/0` and an `open()` from the app's domain. Android also hands FUSE-bypass mounts
   (`/mnt/pass_through`) to certain privileged packages; find out whether ours qualifies.
2. Files created through the lower FS must end up with the same **owner, mode, SELinux label, project ID (quota) and
   casefold flag** as files created through FUSE. Write a test that creates the same file both ways and compares
   `stat` + `lsattr` + `ls -Z`.
3. Changes made on the lower FS are not seen by MediaProvider until it scans, and other apps' FUSE dentry or
   attribute caches may show stale data for a moment. This is why the changed-paths → media scanner batch (7.4) is
   required.
4. Case-insensitive lookup on both (see 2.1, item 5 under Move).

---

## 8. Behaviours that are easy to get wrong: host tests (Linux, `cargo test`)

Each item is a test case. "MF" marks the cases where Material Files gets it wrong or skips it.

**Paths and names**
1. A name with invalid UTF-8 (`b"\xff\xfe.txt"`) lists, sorts, copies, renames and deletes. Kotlin gets
   `NAME_NOT_UTF8`.
2. Names containing `\n`, a leading `-`, trailing spaces, 255-byte names, and a path longer than 4096 via `*at`
   calls.
3. `..` in archive entry names, an absolute entry name, and `a/../../b` cannot escape the extraction target
   (MF normalises: `ArchiveReader.kt:37-80`). Also test a symlink entry pointing outside followed by a file entry
   "through" it (the classic zip-slip via symlink).
4. Duplicate naming: `a.txt` → `a (1).txt`, `a (1).txt` → `a (2).txt`, `a.tar.gz` → `a (1).tar.gz`, `.bashrc`,
   a directory `dir.d`, a name with no extension, and a ` (N)` with N near `u32::MAX`.

**Copy / move core**
5. Copy onto itself (same inode) is a no-op, but **case-only rename `a`→`A` on a casefold directory really renames**
   (MF: silent no-op, see 2.1). Test on a loop-mounted f2fs or ext4 image with `-O casefold` and `chattr +F`.
6. "Into itself" through a symlink alias or bind mount (`/sdcard/x` → `/storage/emulated/0/x/sub`) is detected by
   inode, not by path prefix (MF: prefix only).
7. Replace keeps the old target intact if the new copy fails halfway (inject ENOSPC with a small tmpfs, or kill the
   reader). MF deletes the target first.
8. Move across file systems (tmpfs → ext4): the target is fsynced before the source is unlinked. If the source unlink
   fails (read-only source dir), the target copy is removed and the error reported. Partial target removed on cancel.
9. Move of a directory tree across file systems with a conflict halfway: merge semantics, and source directories
   removed only when empty, post-order.
10. Symlink copy: relative and absolute targets kept verbatim, a dangling link copied as a link, **replace an existing
    symlink succeeds** (MF bug: `LinuxCopyMove.kt:158-175`).
11. **xattr copy copies the source values** (MF bug at `LinuxCopyMove.kt:219` reads the target). `user.*` always;
    others only with Preserve::All.
12. Attribute order: chown before chmod (setuid survives); mtime set last, after the data and after any xattr write.
    atime preserved only with Preserve::All. Metadata failures never fail the job, but they are counted and reported.
13. Special files (fifo, socket, char device) under root: create with `mknod` or skip with a clear error. Never open a
    fifo for reading (it blocks forever).
14. Sparse files: copying through `copy_file_range` keeps size and content (holes optional). A 0-byte file and a file
    that grows while being copied (copy reaches EOF early and reports the bytes actually copied) both work.
15. Hardlinks within a copied tree: decide (copy twice, like MF, or relink by inode) and assert the choice.

**Job engine**
16. Scan totals: a regular-file byte sum that matches `du --apparent-size -b` minus directory sizes (MF counts
    directory `st_size`; decide and assert). Skip reduces the totals the way the spec says.
17. A scan error (unreadable directory mid-tree) asks Retry / Skip / Skip-all and does not abort (MF aborts).
18. Conflict "all" flags are **per question kind**: replace-all must not auto-merge directories; skip-all for
    conflicts must not skip I/O errors.
19. Cancel while parked on a question wakes the worker and ends `Cancelled` within 100 ms. Cancel during a 4 GiB
    copy stops within one copy step. Cancel during `copy_native` (SMB copychunk) is honoured between chunks.
20. Pause/resume between nodes; a snapshot is consistent (seqlock: never `bytes_done > bytes_total` unless the source
    grew; the test asserts the documented behaviour).
21. Many small files (100 k × 1 KiB): progress throttling keeps the snapshot updates ≤ 10/s and the job is not slower
    than `cp -r` by more than 20 %.
22. Two jobs touching the same target directory (a queue rule or both succeed with distinct names: assert which).

**Listing / watch / search**
23. A listing of a directory with an entry that disappears between `getdents` and `fstatat` returns it with `ERR`
    (or drops it), never fails the whole listing.
24. Symlink to a directory sorts with directories (directories-first uses the target kind); a broken link sorts as a
    file.
25. Natural sort: `file2 < file10`, `01` vs `1` deterministic, `.hidden` and `#tmp` after normal names, DESCENDING
    keeps directories first. Locale: `ä` near `a` for de_DE.
26. inotify: a burst of 10 k creates gives one coalesced diff (or OVERFLOW → full re-list), never a stuck watcher.
    Watch survives `rm -rf` of the watched directory itself (IN_DELETE_SELF/IN_IGNORED → watch ends, UI is told).
    Rename into and out of the directory (IN_MOVED_FROM/TO).
27. Search follows symlinks with loop detection by `(dev, ino)` (a symlink loop `a/b -> ..` terminates). Results
    stream in batches; cancel stops the walk. Case-insensitive match for non-ASCII (`Ä` finds `ä`).
28. Directory size: apparent and allocated (`st_blocks`) both reported; hardlinked files counted once in the allocated
    figure (MF counts every time).

**Archives**
29. Zip with AES-256 and a wrong password → a typed `PasswordRequired`, never a matched error string (MF matches
    libarchive's message text). Header-encrypted 7z asks for the password at listing time.
30. Zip with CP437 / Shift-JIS names and no UTF-8 flag: an encoding override per archive gives the right names; the
    default is a heuristic or UTF-8 with lossy display.
31. Index invalidation: the archive file changes (mtime/size) → the next listing re-indexes automatically (MF needs a
    manual reload).
32. Reading the last entry of a large non-solid zip does not decompress earlier entries (random access via the central
    directory); a tar.gz entry read is a sequential scan (expected).
33. Tar hardlink entries extract as hardlinks or copies, not as empty files (MF ignores `hardlink`).
34. Compress then extract round trip keeps names (bytes), mtime, mode and symlinks; a failed compress removes the
    partial archive.

**Network** (against local servers in containers on comrade: Samba, OpenSSH, vsftpd/pure-ftpd, nginx-dav or Apache
mod_dav)
35. Connect timeout to an unroutable address (100.x, no answer) fails within the configured limit (e.g. 3 s); no
    backend may hang forever (MF sets no timeouts).
36. SFTP unknown host key → `HostKeyUnknown{fingerprint}` question; a changed key is a hard error (MF accepts any
    key).
37. FTP 550 on a missing file vs on a permission error is told apart by a follow-up stat. WebDAV 409 on a missing
    parent maps to NotFound.
38. FTP pool: a server that closes idle connections after 30 s; the next operation transparently reconnects
    (NOOP check) and the pool expires idle clients.
39. SMB: server-side copy used on the same share (assert the bytes never crossed the client: count bytes read); rename
    across shares falls back to copy+delete; an in-flight read is not cancelled in a way that desyncs the session (if
    the Rust crate has the same issue as smbj).
40. WebDAV: a redirect shown as a link; Range GET reads with 206; a server without PATCH/PUT-Range refuses random
    writes with NotSupported; mtime not settable is reported as a metadata warning, not a failure.
41. Credentials never appear in URIs, logs, error messages or the listing buffer.

**Root helper**
42. Helper protocol version mismatch is refused; helper killed mid-copy → job error `Disconnected`, next call
    relaunches; fd passing works, and if fd passing is refused (simulate by policy), the proxied stream path is used
    automatically.

---

## Appendix: files read for this report

provider/: `FileSystemProviders.kt`; common/ (`CopyOptions`, `OpenOptions`, `LinkOptions`, `PosixFileAttributes`,
`PosixFileAttributeView`, `PosixFileType`, `PosixFileMode`, `AbstractPath`, `ByteStringListPath`,
`AbstractFileByteChannel`, `ForeignCopyMove`, `ProgressCopyOption`, `InputStreamExtensions`, `PathExtensions`,
`WatchServicePathObservable`, `AbstractPathObservable`, `PollingWatchService`, `LocalWatchService`, `FileSystemCache`,
`WalkFileTreeSearchable`); linux/ (all main files, syscall/`Syscall.kt`, `SyscallException.kt`, `StructDirent.kt`);
root/ and remote/ (launchers, rootable dispatch, AIDL in `app/src/main/aidl/…/provider/remote/`);
`app/src/main/jni/{syscall.c,hiddenapi.c}`; `app/build.gradle`. Backends smb/sftp/ftp/webdav, archive, document,
content, storage/, file/, filejob/, filelist/ and fileproperties/ were read in parallel passes; their line references
are quoted above as found.
