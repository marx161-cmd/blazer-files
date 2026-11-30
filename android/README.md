# blazer-files — Android shell

Step 3 of the blazer-files plan: the JNI bridge and a thin Kotlin app on top of
the Rust core in `../rust/`. **Nothing here is installed**; no adb is used.

```
android/
  rust-jni/     its own Cargo workspace: crate `blazer_fs_core`
                (cdylib libblazer_fs_core.so + rlib for the host tests) and a
                host copy of the root daemon for the JVM tests
  app/          Gradle project, Kotlin + Views + XML, two product flavors
../rust/crates/fs-root/   blazer-rootd (uid 0) + RootBackend (the pipe client)
../rust/crates/fs-net/    SFTP/SMB backends (the desktop place uses SFTP)
```

## Look

- **Glass theme (default).**  `Theme.Blazer.Glass` makes the activity window
  translucent and shows the system wallpaper (`windowIsTranslucent` +
  `windowShowWallpaper`; the same works under `android.uid.system`, and the
  insets stay ours via edge-to-edge).  Panels are dark low-alpha slabs
  (`GlassPalette`: pane 72 %, toolbar/dialog 86-95 %), text rows carry a 20 %
  black scrim, dividers are thin teal hairlines.  From API 31 the window asks
  the window manager for blur behind (`FLAG_BLUR_BEHIND` +
  `blurBehindRadius`, 18 dp) when `isCrossWindowBlurEnabled`; if the platform
  refuses it the tint alone is the look — no crash, no visible error.  Lint
  numbers: primary text is 9.7:1 and secondary 8.5:1 on a pure-white wallpaper
  (4.5:1 is AA), hairline 3.07:1; `GlassThemeTest` asserts all of them.
- **Themes kept.**  Light, Dark, OLED and "follow system" are still in the
  theme menu; the stored values keep their old meaning (0 was "system" and is
  now Glass, the new default).
- **Holo flicker (lighter than the launcher dock).**  `ui/holo/` draws a
  transparent overlay over each list: upward scan lines, a light bar sweeping
  up every 3.2 s, a slow shimmer, and a faint pulsing rim on the selected row.
  Off / light (default) / strong in the menu; `HoloMode` holds the numbers
  (light: 5 % scan depth, 2 % shimmer, 8 % sweep).  Cost: no timer at all when
  the mode is off or the window is not visible; otherwise one `invalidate()` of
  the small overlay view every 90-100 ms (10 fps) — the RecyclerView is not
  redrawn.  API 33+ uses one AGSL `RuntimeShader`; older devices (or a refused
  shader) fall back to a `LinearGradient` sweep plus line rectangles.
- **Icons.**  The 41 `ic_daemon_*` vectors are generated from the Daemon icon
  set by `tools/daemon_icons.py` (`--check` in CI terms).  `logic/IconTable.kt`
  is the single MIME/extension/action -> icon table, and the tint rule: teal
  `#66FFE8` everywhere, red `#FF0062` for Delete/Replace and danger dialogs.

## The desktop as a file system ("comrade")

- A fifth root row, **comrade**, next to Internal storage / Termux home /
  Device root / Root (uid 0).  Backend: SFTP through `fs-net`, over Tailscale,
  `comrade.taile6163a.ts.net` with `100.108.8.60` as the fallback address, port
  22, user `comrade`, start folder `/home/comrade`, free navigation above it.
- **Auth** reuses Termux's own identity: the app is uid 1000, so it reads
  `/data/data/com.termux/files/home/.ssh/config` (a `Host` block if one names
  the desktop) and otherwise `/data/data/com.termux/files/home/.ssh/id_ed25519`;
  `known_hosts` is Termux's too.  Only paths are passed to Rust; key material
  never leaves the key file and is never logged.  The phone's config has no
  comrade block today, so the default key is what is used.
- **Tag 3** is the bridge location for a place:
  `tag u8 | spec_len u16 LE | "sftp://user@host:port" | path bytes`, decoded by
  `rust-jni/src/net.rs` into `RootSpec::Sftp`.  A place is registered once with
  `nativeNetPlaceSet` (id, spec, identity path, known_hosts path); the registry
  factory for `sftp` is the only new backend.
- **Basically local**: the row shows state (not connected / connecting /
  connected / unreachable · reason); on app start every place is probed in the
  background (800 ms) and, when something listens, a cheap listing of the start
  folder runs (fs-net connect timeout 5 s, operation timeout 30 s).  A folder
  that was listed once keeps its model while it refreshes, so a revisit paints
  instantly and then updates.
- **Host keys**: unknown = one "accept" dialog with the SHA-256 fingerprint;
  CHANGED = a blocking red warning whose only way forward is "Replace the key"
  (fs-net removes the old line, fs-net refuses to accept a changed key).
- **File work**: copy/move in both directions, delete, rename, new folder,
  search and properties go through the existing job engine, so progress,
  pause, resume, cancel and conflict questions are the same code as local.
  A network place is never treated as a "dangerous" path (no root dialog);
  its destructive confirmations are the ordinary ones, with the red button.
- **More places later**: "Add a network place" (menu) stores
  `label|user@host:port|start folder` in the prefs; `NetPlaces.parseNewPlace`
  validates it.  Only sftp:// places are accepted in this step.

## Root (uid 0)

An app process cannot be uid 0, so root is a second run of our own core:

- `blazer-rootd` (crate `fs-root`) serves the `fs-local` `Backend` over a
  length-framed binary protocol on **stdin/stdout only** — no socket, nothing
  listening, it exits on EOF, and no path is ever given to a shell.
- `RootBackend` implements `Backend` by speaking to one long-lived child
  started with `su -c <extracted daemon>`; requests are strictly serialised
  (one in flight), reads/writes are 256 KiB chunks, a dead child is a typed
  `Disconnected` and the next call restarts it once.
- The daemon is packaged as `lib/arm64-v8a/libblazer_rootd.so`; `RootSupport`
  copies it out of the APK to `filesDir/native/blazer-rootd-<build>` and marks
  it executable (libs are mapped from the APK, not extracted, so the copy is
  what `su` can exec).
- Locations: bridge tag `2` (`PathBytes.rootLocationOf`), `RootSpec::Root` in
  the core.  The pane shows a **Root (uid 0)** row; `root:` marks such paths in
  the path bar, and destructive actions on them always show the full path.
- Host tests start the daemon directly: the Gradle test task sets
  `BLAZER_ROOTD_NO_SU=1`, and `cargo test -p fs-root` runs the full conformance
  over pipes (incl. 512 MiB streamed copy with flat memory and a killed child).

## System user id

Both flavors declare `android:sharedUserId="android.uid.system"` and are signed
with the platform key (`TERMUX_*`), the dev flavor included (label
"Blazer Files (dev)", package `dev.blazer.files`).  The previously installed
debug-signed dev build uses a different signature and no shared user, so it
must be uninstalled before installing this one.

## Build

```sh
# host tests.  The JVM decoder fixtures in app/src/test/resources/fixtures are
# committed; only regenerate them (when a wire format changes) with
#   BLAZER_WRITE_FIXTURES=1 nice -n 15 cargo test
cd rust-jni && nice -n 15 cargo test

cd .. && nice -n 15 ./gradlew :app:testDevDebugUnitTest \
    :app:assembleDevDebug :app:assembleSystemRelease \
    :app:lintDevDebug :app:lintSystemRelease

# the network place through the real bridge (host): pure/closed-port cases run
# always; a live local sshd runs only with BLAZER_NET_TESTS=1 (same gate as
# fs-net's own live tests) and skips itself when there is no sshd.
BLAZER_NET_TESTS=1 nice -n 15 ./gradlew :app:testDevDebugUnitTest

# regenerate / verify the icon vectors from the Daemon set
python3 tools/daemon_icons.py           # write
python3 tools/daemon_icons.py --check   # fail on a missing/stale drawable
```

Gradle runs `cargo ndk -t arm64-v8a --platform 33` itself (`cargoNdkArm64`),
so the `.so` is always rebuilt before packaging.  The Android SDK path is in
`local.properties`; the newest NDK under `$ANDROID_SDK_ROOT/ndk` is used.

- `dev` flavor: `applicationId dev.blazer.files`, launcher, debug-signed.
  Grant "All files access" (MANAGE_EXTERNAL_STORAGE) in Settings, or
  `appops set dev.blazer.files MANAGE_EXTERNAL_STORAGE allow`.
- `system` flavor: `applicationId com.android.documentsui`, signed with the
  homelab TERMUX_* platform key from `~/.gradle/gradle.properties` when those
  properties exist (unsigned otherwise).  dex and `lib/arm64-v8a/*.so` are
  stored uncompressed for the ROM.

## Layout

| Path | What |
|---|---|
| `rust-jni/src/ctx.rs` | context (registry, job engine, MIME table, listing cache), location bytes |
| `rust-jni/src/net.rs` | network places: place table, SFTP factory, tag 3, host-key calls |
| `rust-jni/src/listing.rs` | list + cached re-sort |
| `rust-jni/src/props.rs` | properties, statfs, caps |
| `rust-jni/src/search.rs` | streaming, cancellable search session |
| `rust-jni/src/watch.rs` | inotify watch session, coalesced diffs |
| `rust-jni/src/wireext.rs` | diff batch / properties / fsinfo records |
| `rust-jni/src/abi.rs` | the plain C ABI (what the host tests call) |
| `rust-jni/src/jni_bridge.rs` | `Java_dev_blazer_files_NativeBridge_*` |
| `app/.../NativeBridge.kt` | the external functions (32 core + the net/error-code additions) |
| `app/.../Core.kt` | context, IO/root/net threads, location/path helpers |
| `app/.../logic/IconTable.kt` | the one MIME/extension/action -> icon + tint table |
| `app/.../logic/GlassPalette.kt` | glass tokens, blur policy, WCAG contrast math |
| `app/.../logic/NetPlaces.kt` | place values, the comrade preset, place text format |
| `app/.../logic/NetStates.kt` | roots-row state machine + host-key record |
| `app/.../logic/NetIdentity.kt` | ssh_config resolution -> identity path (never key material) |
| `app/.../ui/NetSession.kt` | live place state, background warm-up, key decisions |
| `app/.../ui/holo/` | HoloMode numbers, the AGSL pass, the overlay view |
| `tools/daemon_icons.py` | SVG -> vector drawable converter for the Daemon set |
| `app/.../wire/` | listing / snapshot / question / properties / diff decoders |
| `app/.../ui/` | pane host, pane fragment, tree adapter, action strip, jobs UI |
| `app/.../host/` | SAF trees: roots discovery, children queries → BLS1 buffer |
| `app/.../picker/` | PickActivity, Trampoline, local→document URI mapping |
| `app/.../files/` | FilesActivity (VIEW root/directory), ScopedAccess stub |

## Known limits of this step

- Names travel as UTF-8 strings through Kotlin; a file name that is not valid
  UTF-8 displays lossily and cannot be renamed from the UI yet (the core and
  the wire format keep the raw bytes).
- Watch diffs are used as a trigger: a changed directory is re-listed (cheaply,
  in Rust) instead of patching rows in place.
- Native handles (context, listings, watches, searches) are ids in a Rust
  handle table and are owned by one Kotlin `NativeHandle` each: a repeated free
  or a poll after free is a typed error, never undefined behaviour.
- The root backend has no watch stream (the pipe protocol is request/reply);
  root folders refresh on resume, on Refresh and after their own jobs.  Network
  folders are the same (SFTP has no watch) and are not cached across app runs.
- Network places exist for SFTP only in this step (SMB is in fs-net but no UI
  creates one); only one place (comrade) ships configured.
- A network place uses whichever host answered (Tailscale name first, numeric
  fallback second); a fallback session is a second registry instance, so an
  in-flight job keeps the address it started with.
- Additive changes to the existing crates: `fs-types::RootSpec::Root` (new
  variant, `scheme()`/`Display` arms) and, for the places,
  `rust-jni/src/net.rs` + tag 3; `fs-net` is used as-is, nothing in it changed.
- SAF/provider roots are browsable and pickable (files too, since review F9);
  copying between a provider and a local folder is not implemented, and such
  rows are refused by the job guard instead of failing later.
- Provider display names are sanitised for the path model (`/` → U+2215,
  empty → `(unnamed)`, duplicates → ` (2)`); the picker resolves each row to
  its own document.  Provider tree ids are stable across refreshes.
- Picker: tree grants and single-document URIs are produced through the stock
  ExternalStorageProvider for the primary volume only; every other local path is
  browsable but cannot be returned as a document (a FileProvider scoped to `/`
  was removed in the review round).  A name that is not valid UTF-8 cannot be a
  document id and is refused with a message.
- No thumbnails, grid, archives, SMB places, sorter UI, root helper.
