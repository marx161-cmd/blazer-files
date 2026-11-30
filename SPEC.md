# Architecture & Implementation Spec: Custom `DocumentsUI` + Rust Core (`blazer-files`)

**Target Platform:** Pixel 10 Pro (`blazer`), Android 16 (SDK 36), crDroid 12.14 (`user` build, platform-signed)  
**Package / Identity:** `com.android.documentsui` (priv-app, signed with platform/Termux key `ce89479e…b124`)  
**Goal:** Replace the sluggish stock `DocumentsUI` file manager and third-party closed-source dependencies (MiXplorer) with a unified, fast, deterministic system file manager and SAF picker backed by a Rust core engine.

---

## 1. Executive Architecture

Instead of maintaining a brittle, 59,000-line Java/Kotlin monolith or porting Soong-coupled AOSP views to Gradle, we split the system cleanly along the **JNI / IPC boundary**:

```
┌─────────────────────────────────────────────────────────────────────────┐
│                    Android Framework / Calling Apps                     │
│  (OPEN_DOCUMENT, CREATE_DOCUMENT, GET_CONTENT, OPEN_DOCUMENT_TREE)      │
└───────────────────┬─────────────────────────────────┬───────────────────┘
                    │                                 │
                    ▼                                 ▼
┌───────────────────────────────────┐ ┌───────────────────────────────────┐
│   com.android.documentsui (APK)   │ │   External DocumentsProviders     │
│  • PickActivity / Trampoline      │ │  • Termux (com.termux.documents)  │
│  • Compose / Thin Kotlin UI       │ │  • Plenum / Linux Proot           │
│  • FileOperationService (BG)      │ │  • Immich & Comrade SMB Bridges   │
└───────────────────┬───────────────┘ └─────────────────┬─────────────────┘
                    │ Coarse-Grained JNI (Protobuf/Bincode)│
                    ▼                                   │
┌───────────────────────────────────────────────────────┴─────────────────┐
│                       libblazer_fs_core.so (Rust)                       │
│  • Fast Local VFS (getdents64, io_uring / copy_file_range, rayon)       │
│  • Search & Index Engine (glob, regex, ripgrep-style parallel walk)     │
│  • Native Network Clients (SMB2/3 for comrade, HTTP/2 for Immich)       │
│  • Archive Engine (zip, tar, zstd, 7z streaming)                        │
│  • Job Scheduler (cancellation tokens, atomic progress, resume/verify)  │
└─────────────────────────────────────────────────────────────────────────┘
```

### Core Design Principles
1. **Preserve System Identity:** Keep package name `com.android.documentsui`, platform signature (`ce89479e…b124`), `MANAGE_DOCUMENTS` permission, and `.picker.PickActivity` / `.picker.TrampolineActivity` component names so framework intent resolution and SAF contracts remain 100% intact.
2. **Coarse-Grained JNI:** Never cross JNI per file row or `Cursor` cell. Pass batched queries/commands (`ListRequest`, `CopyJobSpec`, `SearchQuery`) and receive contiguous byte buffers (`bincode` / FlatBuffers) or shared ring-buffer progress snapshots.
3. **Pure-Rust Host Testability:** 85% of the logic lives in a platform-agnostic Rust workspace (`blazer-fs-core`) tested via `cargo test` on `comrade` before touching Android.
4. **Tailnet-Aware Resilience:** Network providers (`comrade` SMB `100.108.8.60`, Immich `100.109.55.11:2283`) enforce strict connect/probe timeouts (≤ 350 ms) and fast-fail when off-tailnet (`AWAY`), preventing SAF picker hangs.

---

## 2. Repository & Build Topology

### Directory Layout
```text
blazer-documentsui/
├── rust/
│   ├── Cargo.toml                  # Workspace root
│   ├── crates/
│   │   ├── fs-core/                # Local VFS, parallel walker, copy/move, hashing, search
│   │   ├── fs-net/                 # SMB2/3 client (comrade) + Immich REST/CLIP client
│   │   ├── fs-archive/             # Streaming zip/tar/zstd/7z read & pack
│   │   └── fs-jni/                 # cdylib -> libblazer_fs_core.so (aarch64-linux-android)
├── android/
│   ├── Android.bp                  # Soong module definition (drops directly into ROM tree)
│   ├── AndroidManifest.xml         # Merged manifest with priv-app + SAF declarations
│   ├── res/                        # Preserves DocumentsUICustomization overlayable names
│   └── src/main/kotlin/com/android/documentsui/
│       ├── jni/                    # NativeBridge.kt + Zero-copy buffer decoders
│       ├── picker/                 # PickActivity, TrampolineActivity, SaveFragment
│       ├── browser/                # Compose UI (dual-pane/tabs, dir list, grid, inspector)
│       ├── providers/              # Built-in DocumentsProviders (Immich, Comrade, Archives)
│       └── service/                # Foreground FileOperationService + progress notifications
└── scripts/
    ├── build-rust.sh               # Cross-compiles aarch64-linux-android release .so
    └── deploy-apatch.sh            # Packages APatch hybrid_mount module for instant testing
```

### Build & Deployment Pipeline
* **Phase 1 — Rapid Iteration (APatch Overlay):**
  * Compile Rust `.so` via `cargo ndk -t arm64-v8a -p 36 build --release` (with `jniLibs.useLegacyPackaging = false` so uncompressed `.so` files are mmap'd directly from the APK).
  * Build APK in-tree (`mka DocumentsUI`) or via Soong prebuilt import (`android_app_import` with `presigned: true` / `certificate: "platform"`).
  * Mount over `/system/priv-app/DocumentsUI/DocumentsUI.apk` via APatch `hybrid_mount` module. Zero `ComponentResolver` priority caps; full priv-app permissions preserved.
* **Phase 2 — OTA Promotion:**
  * Point local manifest `packages/apps/DocumentsUI` to the fork repository (or `prebuilts-apk/`), bump `versionCode` (> 36), add row to `APPS_MANIFEST.md`, and disable the APatch overlay module post-OTA.

---

## 3. Rust Core Specification (`libblazer_fs_core.so`)

### 3.1 Crate Breakdown & Dependencies
| Crate | Responsibility | Key Libraries |
| :--- | :--- | :--- |
| **`fs-core`** | Fast directory listing, metadata/stat batching, copy/move engine, BLAKE3 checksums, recursive disk usage, parallel search | `rustix` (direct `getdents64` / `statx` / `copy_file_range`), `rayon`, `ignore` (ripgrep walker), `blake3`, `memmap2` |
| **`fs-net`** | Tailnet-aware SMB2/3 (`[comrade]`, `[pixel]`, `[DDRXT4]`) and Immich API (`x-api-key` auth, albums, CLIP smart search, thumbnails) | `tokio`, `pavao` or `smb` crate, `reqwest` (rustls, connection pooling, 350ms connect timeout) |
| **`fs-archive`** | Mount archives as virtual directories; streaming extraction & compression | `zip`, `tar`, `zstd`, `sevenz-rust` |
| **`fs-jni`** | FFI boundary, Tokio runtime handle, job registry (`DashMap<JobId, JobHandle>`), panic catching (`catch_unwind`) | `jni`, `bincode`, `dashmap`, `once_cell` |

### 3.2 High-Efficiency Local File Operations (`fs-core`)
Stock `DocumentsUI` copies files via Java `InputStream`/`OutputStream` loops over Binder/FUSE, incurring massive user/kernel context-switch overhead.
* **Kernel-Space Zero-Copy:** For local `/storage/emulated/0` paths where direct POSIX access is available, use `rustix::fs::copy_file_range` or `sendfile` with fallback to 4 MiB aligned buffer splice loops.
* **Batched Directory Reads:** Use `getdents64` + `statx` (requesting only `STATX_TYPE | STATX_MODE | STATX_SIZE | STATX_MTIME`) instead of per-file `Java.io.File` JNI calls. Sort and filter in Rust before serializing a single contiguous byte array back to Kotlin.
* **Deterministic Job Engine:**
  * Every mutation (`Copy`, `Move`, `Delete`, `Chmod`, `ArchivePack`, `ArchiveExtract`) returns a `u64` `JobId`.
  * State is stored in an atomic struct (`bytes_done`, `bytes_total`, `files_done`, `files_total`, `current_path`, `status`, `error_code`) polled by Kotlin every 100 ms—eliminating JNI callback storms.
  * Supports conflict policies (`Overwrite`, `Skip`, `RenameAuto`, `AskUser` via condvar pause/resume) and post-copy `BLAKE3` verification toggle.

### 3.3 Network & Immich Integration (`fs-net`)
Rather than maintaining separate companion APKs, embed two high-speed, read/write `DocumentsProvider` implementations directly inside `com.android.documentsui` (matching how AOSP embeds `ArchivesProvider`):
1. **`ComradeSmbProvider` (`com.android.documentsui.smb`):**
   * Exposes `comrade` (`100.108.8.60`) shares (`[comrade]`, `[pixel]`, `[DDRXT4]`) as native SAF roots.
   * Implements `openDocument()` using a Rust-backed `ProxyFileDescriptorCallback` (seekable streaming over SMB2/3 without downloading entire multi-GB videos to `/cache` first).
2. **`ImmichDocumentsProvider` (`com.android.documentsui.immich`):**
   * Connects to `http://100.109.55.11:2283` using `x-api-key` stored in encrypted SharedPreferences / Android Keystore.
   * Exposes virtual roots/folders: **Timeline**, **Albums**, **People/Faces**, and **Smart Search (CLIP)** (mapped to `Root.FLAG_SUPPORTS_SEARCH`).
   * Serves `/api/assets/{id}/thumbnail` with a bounded LRU disk cache in Rust (`sled` or flat-file CAS) and streams `/api/assets/{id}/original` on `openDocument()`.
3. **Tailnet Probe Guard:**
   * Before querying remote roots or `queryRecentDocuments()`, `fs-net` runs a non-blocking TCP SYN check (`350 ms` timeout) against the Tailscale endpoints. If unreachable (`AWAY`), `queryRoots()` immediately returns cached/offline status or hides the root so local SAF pickers open in `< 30 ms`.

---

## 4. Android UI & Framework Layer (`com.android.documentsui`)

### 4.1 What to Keep, Strip, and Replace
| Component | Action | Rationale |
| :--- | :--- | :--- |
| `.picker.PickActivity` & `.picker.TrampolineActivity` | **Keep Class Names & Intent Filters** | Required for `OPEN_DOCUMENT`, `CREATE_DOCUMENT`, `OPEN_DOCUMENT_TREE`, and priority `120` `GET_CONTENT` interception. |
| `TrampolineActivity` Photo Picker Redirect | **Make Configurable / Strip Redirect** | Prevents `GET_CONTENT image/*` from hijacking to MediaProvider's Photo Picker when you want full Immich/SMB/filesystem browsing. |
| Work Profile / Multi-User Tabs, Scoped Access, Statsd Metrics, Peek | **Rip Out** | Removes ~15,000 lines of dead/unused AOSP complexity (`ProfileTabs*`, `ScopedAccessActivity`, `DocumentsStatsLog`). |
| `DocumentsUICustomization` RRO Overlay | **Preserve Resource IDs** | Ensures Lineage's `/product/overlay/DocumentsUIOverlay.apk` continues to apply M3 styling cleanly without silent breakage. |
| Directory Browser, Dual-Pane/Tabs, Search, Inspector | **Rewrite in Jetpack Compose** | Thin, reactive UI rendering state slices directly from Rust (`StateFlow<DirSnapshot>`). |

### 4.2 Power-User File Manager Features (Replacing MiXplorer)
* **Tabbed / Split-Pane Navigation:** Persistent workspace tabs (Internal Storage, Termux Home, `comrade/DDRXT4`, Immich, Downloads) with instant tab switching and drag/move between panes.
* **Inline Batch Operations:** Regex/template batch rename (previewed in Rust before execution), recursive folder size breakdown, `BLAKE3`/`SHA-256` hash comparison, and archive inspection without extraction.
* **Root / Shell Escape Hatch (Optional):** Because the device runs APatch/Magisk-style root (`su`), allow an optional privileged helper mode in Rust (`blazer-root-helper` over Unix domain socket) for inspecting `/data` or `/system` paths when explicitly toggled by the user.
* **Unified `FileOperationService`:** Foreground service holding a partial wake lock during large transfers, displaying real-time throughput (`MB/s`), ETA, and pause/cancel controls in the notification shade and in-app job drawer.

---

## 5. Phased Implementation Roadmap

### Milestone 1: Rust Core & Host Benchmark (`comrade`)
- [ ] Initialize `rust/` Cargo workspace (`fs-core`, `fs-net`, `fs-archive`, `fs-jni`).
- [ ] Implement `getdents64` directory listing, `copy_file_range` job runner, and `ignore`-based parallel search.
- [ ] Implement SMB2/3 client (`100.108.8.60`) and Immich client (`100.109.55.11:2283`) with `350 ms` tailnet reachability guard.
- [ ] Benchmark on `comrade` against 50,000 files (`cargo bench`): target `< 40 ms` full directory listing + sort.

### Milestone 2: JNI Bridge & Standalone `DocumentsProvider` Verification
- [ ] Build `libblazer_fs_core.so` for `aarch64-linux-android` (`API 36`).
- [ ] Wire `ComradeSmbProvider` and `ImmichDocumentsProvider` and verify root discovery, thumbnail streaming, and `AWAY` failover inside existing `DocumentsUI`.

### Milestone 3: `DocumentsUI` Fork & APatch Overlay Deployment
- [ ] Fork `crdroidandroid/android_packages_apps_DocumentsUI` (`16.0` branch).
- [ ] Strip legacy multi-user/metrics/scoped-access deadwood; wire `FileOperationService` and `DirectoryLoader` to `NativeBridge`.
- [ ] Replace directory browser & picker views with the streamlined Compose UI (preserving `.picker.PickActivity`, `.picker.TrampolineActivity`, and `DocumentsUICustomization` overlayable resources).
- [ ] Deploy via APatch `hybrid_mount` module (`deploy-apatch.sh`) and validate `OPEN_DOCUMENT`, `OPEN_DOCUMENT_TREE` (Termux/Plenum), and `GET_CONTENT`.

### Milestone 4: ROM Integration & MiXplorer Retirement
- [ ] Add `com.android.documentsui` entry to `APPS_MANIFEST.md` and local ROM manifest (`versionCode >= 37`).
- [ ] Remove `MiXplorer` from `PRODUCT_PACKAGES` in `device-secur.mk` once parity is confirmed.
- [ ] Build full OTA (`blazer-ota-build`) and disable the temporary APatch overlay module.
