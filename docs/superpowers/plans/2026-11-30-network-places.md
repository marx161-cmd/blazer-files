# Network places (SFTP + SMB) — Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Add SFTP and SMB places, publish each as a DocumentsProvider root, and make our picker and other apps able to pick from them; comrade uses Tailscale `none` auth, pane B starts at comrade's home.

**Architecture:** MaterialFiles' `storage/` entry model is ported to a Kotlin `Place` (protocol, authority, secret, relative path) with a `PlaceStore`; the Rust `fs-net` backends (already ported) gain `none`-first auth and SMB spec/secret wiring; the provider's existing location-based IO is reused with per-place `net<id>` roots and relative docIds.

**Tech Stack:** Kotlin/Views app (`android/`), Rust core (`rust/`, `android/rust-jni/`), russh/smb-rs, JUnit4 host tests, existing device test loop.

**Spec:** `docs/superpowers/specs/2026-11-30-network-roots-design.md`

## Global Constraints

- No secret (SMB password, key passphrase) is ever written to a log, a report, an error message, a docId or a provider exception. Storage is app-private SharedPreferences, keyed by place id.
- DocIds for a place are **relative** to that place's root path; absolute paths are never decoded.
- Host keys are checked (`known_hosts`), TOFU accept in the pane/picker, provider fails closed. Never copy MaterialFiles' promiscuous verifier.
- A network path in the picker must never become a local `root:`/`sd:` URI (the 2b F2 bug) — it becomes `net<id>:<rel>` or the pick is refused.
- No FTP, WebDAV, Immich, SMB share enumeration or LAN discovery.
- Network writes are enabled per transport only after a live **provider** round-trip; a failed gate ships that transport read-only.
- Builds on comrade; no Android build on the Pixel. Device work uses `adb -s 100.69.13.12:5555` / `ssh system@100.69.13.12 -p 8022`.

## Review Focus

1. **DocId containment**: a `net<id>` rel that escapes the place root (`..`, leading `/`, NUL) must fail closed (Task 3).
2. **Secret leakage**: password never in `toString`, logs, error text, or the place encode (Task 1/2).
3. **Picker F2 regression**: a NET location must map to `net<id>` or be refused, never to a local URI (Task 4).
4. **Host-key order**: provider fails closed on an unknown/changed key; pane/picker shows the decision (Task 2/4).
5. **Write gate**: `write_at` over SFTP and SMB is proven by the probe before the flags allow writes (Task 6).
6. **Place migration**: existing `label|user@host:port|start` entries decode as SFTP and keep their id (Task 1).

---

### Task 1: Place model v2 + store + secrets

**Files:**
- Modify: `android/app/src/main/java/dev/blazer/files/logic/NetPlaces.kt`
- Create: `android/app/src/main/java/dev/blazer/files/logic/PlaceStore.kt`
- Modify: `android/app/src/main/java/dev/blazer/files/ui/Prefs.kt` (remove `netPlaceEntries` or delegate)
- Modify: `android/app/src/main/java/dev/blazer/files/ui/NetSession.kt` (load places through `PlaceStore`)
- Modify: `android/app/src/main/java/dev/blazer/files/ui/PaneActivity.kt` (`loadPlaces` uses `PlaceStore`; the add dialog calls `save`/`setSecret`)
- Test: `android/app/src/test/java/dev/blazer/files/NetPlacesTest.kt`

**Interfaces:**
- Produces:
  ```kotlin
  enum class Proto { SFTP, SMB }
  data class Place(
      val id: Int, val label: String, val proto: Proto,
      val user: String, val hosts: List<String>, val port: Int,
      val domain: String?, val relativePath: String, val subtitle: String,
  ) {
      fun spec(hostIndex: Int = 0): String   // sftp://user@host:port | smb://[domain\]user@host:port
      fun host(index: Int): String           // ordered fallback, primary first
      fun providerRootPath(): String  // "/" (SFTP) | "/" + share (SMB)
  }
  object PlaceStore {           // Context-based, app-private SharedPreferences
      fun places(context: Context): List<Place>   // defaults + decoded extras
      fun save(context: Context, place: Place)     // insert or replace by id
      fun remove(context: Context, id: Int)
      fun secret(context: Context, id: Int): String?
      fun setSecret(context: Context, id: Int, value: String?)
  }
  ```
  `NetPlaces.encode/decode` gain protocol, domain and a stable id: `proto|label|[domain\]user@host1,host2:port|relativePath|id`; old three-field lines decode as `Proto.SFTP` with `id = 100 + index`.

- [ ] **Step 1: Write failing tests** for: SFTP and SMB encode/decode round-trips; old `label|user@host:port|start` → SFTP migration; `providerRootPath()` for `DDRXT4/media` → `/DDRXT4`; `spec()` for SMB with a domain; `decode` rejects a bad proto/port; the encode output contains no password field.
- [ ] **Step 2: Run them red** (`./gradlew :app:testDevDebugUnitTest --tests dev.blazer.files.NetPlacesTest`) — unresolved `Proto`/signature.
- [ ] **Step 3: Implement** `Place`, the codec/migration, `PlaceStore`, and route `NetSession`/`Prefs` through it. `COMRADE` keeps id 1, SFTP, `/home/comrade`, no secret. Keep `nextId` semantics.
- [ ] **Step 4: Run green**, then the whole dev suite.
- [ ] **Step 5: Commit** `feat: place model with protocol, secret and relative path`.

---

### Task 2: Transports — `none` auth, SMB spec, secret through JNI, app known_hosts

**Files:**
- Modify: `rust/crates/fs-net/src/sftp.rs` (auth order)
- Modify: `android/rust-jni/src/net.rs` (spec parse, backend choice, credentials)
- Modify: `android/rust-jni/src/abi.rs` (`blazer_net_place_set` secret parameter)
- Modify: `android/app/src/main/java/dev/blazer/files/NativeBridge.kt`
- Modify: `android/app/src/main/java/dev/blazer/files/ui/NetSession.kt` (pass secret; SMB spec)
- Modify: `android/app/src/main/java/dev/blazer/files/logic/NetIdentity.kt` (known_hosts path)
- Test: `rust/crates/fs-net` unit tests; `android/rust-jni/src/net.rs` tests; `NetIdentityTest.kt`

**Interfaces:**
- Consumes: `Place.spec()`, `PlaceStore.secret`.
- Produces: `nativeNetPlaceSet(ctx, id, spec, identity, knownHosts, secret: ByteArray?)`; `parse_net_spec(&str) -> RootSpec` accepting `sftp://` and `smb://[domain\]user@host:port`; an auth helper that tries `authenticate_none` before the configured secret and reports the configured-secret error if both fail; `NetIdentity.knownHosts(appFiles: String)`.

- [ ] **Step 1: Failing tests** — `parse_net_spec` accepts both schemes and rejects `smb://` for the SFTP branch; auth-order helper returns `[None, Password]`/`[None, Key]`; the SMB credential provider returns `Secret::Password` and errors (without exposing it) when no password is stored; known_hosts resolves under the app files dir.
- [ ] **Step 2: Run red** (`cargo test -p fs-net`, `cargo test` in `android/rust-jni`).
- [ ] **Step 3: Implement.** In `sftp.rs`, call `authenticate_none` under `op_timeout`; on success proceed, on failure run the existing match; map a double failure to the configured secret's error. In `net.rs`, extend the place table to hold the protocol, parse `smb://` into `RootSpec::Smb`, construct `SftpBackend` or `SmbBackend` per protocol, and return `Secret::Password` for SMB. Add the secret parameter to the ABI and Kotlin bridge (never log it; `Debug` redacts). Update every `NetIdentity.knownHosts()` caller (`NetSession`, provider) to the app files path.
- [ ] **Step 4: Run green** (`cargo test -p fs-net`, `cargo test` in `android/rust-jni`, gradle dev suite).
- [ ] **Step 5: Commit** `feat: sftp none auth, smb places and app-owned known_hosts`.

---

### Task 3: Provider roots per place

**Files:**
- Modify: `android/app/src/main/java/dev/blazer/files/provider/DocIds.kt`
- Modify: `android/app/src/main/java/dev/blazer/files/provider/DocUri.kt`
- Modify: `android/app/src/main/java/dev/blazer/files/provider/BlazerDocumentsProvider.kt`
- Modify: `android/app/src/main/java/dev/blazer/files/provider/ProviderIo.kt`
- Test: `DocIdsTest.kt`, `DocUriTest.kt`, `DocumentOpsTest.kt`

**Interfaces:**
- Consumes: `PlaceStore`, `Place.providerRootPath()`, `NativeBridge.nativeNetPlaceSet`.
- Produces:
  ```kotlin
  DocIds.setNetworkRoots(roots: List<DocIds.Root>)   // id "net<placeId>", kind NETWORK, path = providerRootPath
  DocIds.resetNetworkRoots()                          // tests
  DocIds.encodeNet(placeId: Int, rel: ByteArray): String
  DocUri.netDocumentIdFor(place: Place, rel: ByteArray): String?
  ProviderIo.ensureNetPlace(place: Place, spec: String, secret: String?)
  ```
  NETWORK docIds are `<netId>:<b64(rel)>`, rel relative to the place root; the root document is empty rel.

- [ ] **Step 1: Failing tests** — net encode/decode round-trip; containment (`../x`, `/abs`, NUL, unknown `net99`) fails closed; the root document is not deletable; `DocsProvider` publishes the six fixed roots first and then each `net<id>` with its title and flags; a decoded net doc yields `netLocationOf(place.spec(), rootPath + rel)`.
- [ ] **Step 2: Run red**, then implement.
- [ ] **Step 3: Implement provider routing.** In each `queryRoots/queryChildDocuments/queryDocument/openDocument/createDocument/deleteDocument/renameDocument/moveDocument` NETWORK branch: decode the place, `ensureNetPlace` on the provider's context, build the network location, and call the existing `ProviderIo` path. Remove the static `comrade` entry from `DocIds.ROOTS` (places now produce `net1`); publish the fixed six first, then each `net<id>` with its title. Network roots advertise read flags until Task 6.
- [ ] **Step 4: Run green** (`./gradlew :app:testDevDebugUnitTest`), then a provider smoke on device: `content query --uri content://com.android.documentsui.doc/root` lists `net1`.
- [ ] **Step 5: Commit** `feat: provider roots for network places`.

---

### Task 4: Picker exposes places

**Files:**
- Modify: `android/app/src/main/java/dev/blazer/files/picker/PickActivity.kt`
- Modify: `android/app/src/main/java/dev/blazer/files/ui/PaneFragment.kt` (`hideNetRows` → keep supported places visible)
- Test: `PickerRulesTest.kt`

**Interfaces:**
- Consumes: `DocUri.netDocumentIdFor`, `DocIds.encodeNet`, `NetSession`.
- Produces: `resolveUri` NET branch; a `hideNetRowsExcept(supportedIds: Set<Int>)`; tree/create acceptance for NET when the place root exists.

- [ ] **Step 1: Failing tests** for the pure mapping: a NET location inside a place → `net<id>:<rel>`; above the place root → null; a NET location never yields a local URI; `treeBlockedFor` returns null only when the place root contains the path.
- [ ] **Step 2: Run red**, then implement.
- [ ] **Step 3: Implement** the visibility rule (places with a provider root), `resolveUri`, `pickTree`, the CREATE path, `EXTRA_INITIAL_URI` for `net<id>:` (reuse 2b's deep-initial path), and picker warm-up + host-key dialog. `PickActivity` must not return a URI for a path outside the place root.
- [ ] **Step 4: Run green** (both flavours), then device: pick a comrade file through the probe from a real caller.
- [ ] **Step 5: Commit** `feat: pick from network places in the picker`.

---

### Task 5: Add/edit place UI + pane B start

**Files:**
- Modify: `android/app/src/main/java/dev/blazer/files/ui/PaneActivity.kt` (add/edit dialog, pane B start)
- Modify: `android/app/src/main/res/values/strings.xml`
- Modify: `android/app/src/main/java/dev/blazer/files/ui/NetSession.kt` (secret on register)
- Modify: `android/app/src/main/java/dev/blazer/files/ui/PaneFragment.kt` (root row start path, tie-break)
- Modify: `android/app/src/main/java/dev/blazer/files/logic/NetPlaces.kt` (`panePath()`)
- Modify: `android/app/src/main/java/dev/blazer/files/provider/ProviderIo.kt` (`forgetNet`)

**Carried from Task 4's review (latent until places are addable here):**
- `Place.panePath()`: SFTP = `relativePath`; SMB = `/` + the share-relative path. The pane's root row and repository listing must use it — today an SMB place's start path is not absolute, so its row cannot open.
- `placeContaining` tie-break: two SFTP places both have provider root `/`; on equal root length prefer the place whose `panePath()` is a prefix of the path (comrade currently wins by store order). Persisting the place id in `PaneState` is the durable fix but not required by this plan.
- `ProviderIo.forgetNet(id)` on place removal (clears the provider's native table).

**Interfaces:**
- Consumes: `PlaceStore`, `NetPlaces.parseNewPlace` (extended with protocol/domain/secret), `PaneFragment.startAt`.
- Produces: add/edit dialog fields matching MaterialFiles (protocol, label, host, port, user, domain, password, share/path); `paneB.startAt(PathBytes.of(NetPlaces.COMRADE.startPath), Core.KIND_NET)` on non-picker launches.

**Auth scope for this plan:** user SFTP places authenticate by **password** only. Key-file auth is deferred because the app (uid 10251) cannot read Termux's key paths and the place model carries no identity path; comrade uses `none`. Do not offer a key field in the dialog.

**Carried from Task 1's review:** the dialog must reject `\` in an SFTP address *before* saving (otherwise the place is stored then silently dropped), and it must catch `PlaceStore.save`'s `IllegalArgumentException` instead of crashing.

- [ ] **Step 1: Implement** the dialog (protocol spinner; SMB asks for domain/user/password/share+path; SFTP asks for user/password/path), save through `PlaceStore`, reload places, warm the new place. Reject `\` in an SFTP address and catch `PlaceStore.save`'s `IllegalArgumentException`.
- [ ] **Step 2: Pane paths.** Add `Place.panePath()` and use it wherever the pane treats a place's folder as a local path (root row start, `NetSession` listing, restore/`placeFor`). Make `placeContaining` prefer the place whose `panePath()` is a prefix when two places share a provider root. Add `ProviderIo.forgetNet(id)` and call it (with `NetSession.forget`) when a place is removed.
- [ ] **Step 3: Implement** the pane B start; no fallback path when comrade is unreachable.
- [ ] **Step 4: Build and device-check**: pane B opens at `/home/comrade`; the add dialog creates an SMB place that appears in the roots list; removing it clears both native tables.
- [ ] **Step 5: Commit** `feat: add/edit places and start pane B at comrade home`.

---

### Task 6: Network writes + device gate

**Files:**
- Modify: `android/rust-jni/src/doc.rs` (lift the blanket network-write refusal)
- Modify: `android/app/src/main/java/dev/blazer/files/provider/DocumentOps.kt`
- Modify: `android/app/src/main/java/dev/blazer/files/provider/BlazerDocumentsProvider.kt` (flags)

**Interfaces:**
- Consumes: the Task 3 route.
- Produces: network writes (`write_at`, create, delete, rename, same-root move) for a transport that passed its probe.

- [ ] **Step 1: Implement** the positional write path for NETWORK locations and the create/write flags. The flags go on now; if a transport's round-trip in Step 3 fails, that transport's flags are dropped and the `doc.rs` refusal for it is restored.
- [ ] **Step 2: Build and install** (`BLAZER_SYSAPP_INSTALL_OK=1 adb -s 100.69.13.12:5555 install -r -t -d <apk>`).
- [ ] **Step 3: Provider round-trip per transport** with `dev.blazer.probe` in a scratch folder: create → write 17 B → read back → rename → delete, over SFTP (comrade) and SMB (`DDRXT4`). Record each command and output. If a transport fails, restore the refusal for that transport, keep it read-only, and ledger the finding.
- [ ] **Step 4: Full suites** (rust workspace, rust-jni, both gradle flavours) and **STATE.md / docs-consolidated** updates.
- [ ] **Step 5: Commit** `feat: network writes after the provider round-trip`.

---

## Final verification (whole branch)

- Pane A `/sdcard`, pane B `/home/comrade`; swipe preserved.
- Add an SMB place `DDRXT4`; it appears as a root in our picker and (via `queryRoots`) to another app.
- Pick a document, a tree, create a file, open a `net<id>:` initial URI from a real caller.
- comrade off: pane B shows the row state, pane A works, picker refuses cleanly.
- No secret in any log/report; `known_hosts` lives under the app files dir.
