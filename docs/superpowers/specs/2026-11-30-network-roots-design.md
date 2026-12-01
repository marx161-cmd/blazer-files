# Network places (SFTP + SMB) — design

Date: 2026-11-30. Status: proposed. Supersedes the comrade-only draft.

This is a **port of MaterialFiles' `storage/` plumbing** (study
`study/01_materialfiles_plumbing.md` §2.3, §2.4, §2.10) onto the Rust backends we
already ported. Where our stack has no MaterialFiles counterpart (our own
DocumentsProvider), the provider plan's rules apply.

## Intent

MiXplorer parity: add **SFTP and SMB places**, see each one as a **root in every
picker** (ours and other apps'), pick files from them into chats, and reach the
desktop and its shares (`/home/comrade`, `/mnt/DDRXT4`, `/mnt/pixel`) without
MiXplorer. Pane A keeps starting at `/sdcard`; pane B starts at comrade's home.

The drives are on comrade: `DDRXT4` and `pixel` are Samba shares of the same
machine, so both transports reach the same files. SFTP also reaches them as plain
paths (`/mnt/DDRXT4`).

## What we copy from MaterialFiles

- **Storage entries** (`storage/Storage.kt`, `SmbServer.kt`, `SftpServer.kt`):
  `id`, `customName`, an authority (host, port, user, SMB domain), `password`,
  `relativePath` (the place's start folder; for SMB the share + path).
- **Add/edit dialogs** (`AddStorageDialogFragment`, `EditSmbServerFragment`,
  `EditSftpServerFragment`): name, host, port, user, authentication
  (password, or SFTP key + passphrase), path. We port the fields, not the
  fragments.
- **Password storage**: MaterialFiles keeps the entries, passwords included, as a
  Parcel blob in private SharedPreferences. We keep the same class of storage
  (app-private `SharedPreferences`, one secret key per place), and never log or
  print a secret — the house rule that overrides MaterialFiles' freedom there.
- **Export to other apps**: proxy `openProxyFileDescriptor` over a seekable
  channel for non-local paths — already our provider's behaviour.
- **Backends**: already ported to Rust (`fs-net` SFTP with password/key; SMB with
  server-rooted paths `share\rest`, positional IO, retry/reconnect).

## Deliberate deviations (and why)

- **Host keys are checked.** MaterialFiles' SFTP uses `PromiscuousVerifier`; the
  study says "Do not copy this". We keep `known_hosts` (TOFU, fail closed in the
  provider).
- **An SMB place names a share.** MaterialFiles lists a server's shares over
  DCE/RPC and browses from the server root; our Rust SMB backend is
  server-rooted but does **not** implement share enumeration yet ("list SMB
  shares from the server entry, not from a share root"). So a place carries
  `share[/path]` explicitly, like MiXplorer's add-share flow. Server-level share
  browsing is a later enhancement.
- **Places are provider roots.** MaterialFiles has no DocumentsProvider; our
  provider plan established roots for local/root paths. Places extend that.
- **No FTP/WebDAV.** The user's decision: SFTP + SMB + Immich only.

## Goals

- Add/edit/remove SFTP and SMB places from the pane.
- Each place is a provider root `net<id>`; our picker and other apps' pickers can
  browse it; document, tree, create and `EXTRA_INITIAL_URI` picks return our URIs.
- comrade connects with Tailscale `none` auth; known_hosts lives in the app.
- Read for both transports; write (create/write/truncate/delete/rename/move)
  enabled per transport only after a live provider round-trip.
- Pane B starts at `/home/comrade`; pane A unchanged.

## Non-goals

- FTP, WebDAV, Immich, SMB share enumeration, LAN discovery.
- Offline cache, background sync, thumbnails/search on network roots.
- A permission toggle.

## Design

### Place model (`logic/Place.kt`)

```kotlin
enum class Proto { SFTP, SMB }

data class Place(
    val id: Int,              // 1 = comrade; >=100 user-added (as today)
    val label: String,
    val proto: Proto,
    val user: String,
    val hosts: List<String>,  // ordered fallback, primary first (comrade: name, then IP)
    val port: Int,            // 22 / 445
    val domain: String? = null,   // SMB only
    val relativePath: String,     // start folder; SMB: "share[/path]"
    val subtitle: String,
)
```

Secret (password, or 1Password-style key passphrase) is stored separately, keyed by
place id, in private SharedPreferences; it never enters a log, a report, or a
provider error message. The comrade place keeps `Proto.SFTP`, `relativePath =
/home/comrade`, no secret.

Store encoding gains the protocol, domain and a **stable id**:
`proto|label|[domain\]user@host1,host2:port|relativePath|id`; decode of the old
`label|user@host:port|start` lines yields `Proto.SFTP` with `id = 100 + index`
(one-time migration). The authority's domain uses the MaterialFiles `domain\user`
form; an SFTP place rejects a domain.

### Transports (`fs-net`, JNI)

- SFTP: attempt `authenticate_none` before the configured password/key; if it
  fails, fall through. (Tailscale SSH accepts none; ordinary servers reject it.)
- SMB: spec `smb://[domain\]user@host:port/share[/path]`; the existing backend is
  server-rooted, so the place's backend path starts with the share.
- `net_place_set` gains the secret it already passes as `None` today (one ABI
  parameter); no new function.
- Known hosts: `<app files>/known_hosts`, shared by pane and provider; TOFU accept
  in the pane/picker, provider fails closed.

### Provider roots

- Root id `net<id>`, title = place label, kind `NETWORK`.
- Backend root path per place: SFTP `/`; SMB `/<share>` (the share is the place's
  root because the server root cannot be listed yet).
- DocIds **relative** to that root (`net1:<base64url(rel)>`), canonical rules as
  for `sd:`; the root document is the empty rel and is not deletable.
- `ProviderIo`: a NETWORK route with its own native context per place, the app's
  known_hosts and the stored secret; reads via `read_at`/proxy fds; writes via
  `write_at` with create/delete/rename/move, gated as below.
- The provider does not share the pane's session (existing rule).

### Picker

- A place appears in the picker when its provider root exists: network rows are no
  longer blanket-hidden; comrade and every user place qualify.
- `resolveUri` maps a NET location to `DocIds.uriFor` → `content://…doc/
  document/net<id>%3A<rel>` for document, tree and create picks.
- `EXTRA_INITIAL_URI` with a `net<id>:` docId opens the picker at that folder.
- Warm-up and the host-key dialog run in picker mode; a picker never silently
  accepts a key.
- Picks above a place's root are refused (SMB: above the share; SFTP: the root is
  `/`).

### Pane

- Pane B starts at `NetPlaces.COMRADE.startPath` (`/home/comrade`) with
  `Core.KIND_NET`, non-picker launches only; the existing NET restore resolves
  place 1.
- comrade unreachable → the place row shows its state; no silent fallback.
- Add/edit place uses the ported MaterialFiles fields; the protocol picker selects
  SFTP or SMB.

### Publication and writes

Two facts per transport, each proven by its own live **provider** round-trip
against a real server, and each an allowlist keyed by protocol in
`logic/NetworkGate.kt`:

- **read — publication.** Before a transport's provider **read** round-trip
  (open a place folder, list it, read a file back through `content://`) has
  passed, an **unverified transport is not published at all**: the place has no
  `net<id>` root, so `queryRoots` does not list it, our picker and every other
  app's picker are not offered it, and its docIds do not decode. SFTP passed on
  2026-12-01 (comrade). SMB has not — no SMB read has ever faced a server,
  because the share needs the operator's `blazer` password typed on the phone —
  so an SMB place is not published today.
- **write.** A published place is writable only after the provider write
  round-trip (probe app: create → write 17 B → read back → rename → delete
  through `openFileDescriptor`), because pane copies use buffered `write_all`,
  not the positional `write_at` that had to face a server. The answer decides
  `Root.FLAG_SUPPORTS_CREATE`, the document flags, the picker's create guard and
  WRITE grants, and the provider's own refusals. A transport that fails its
  write round-trip stays read-only (flags and `DocumentOps` refusals) and the
  finding is ledgered. The old blanket network write refusal in
  `DocHandle::open` is lifted; the app gate is what refuses.

**Scope.** The gate covers the **provider/picker surface**: what the provider
advertises to pickers (`queryRoots`, flags, refusals) and what our picker hands
out (URIs and their grants). The pane's own job engine talks to `fs-net`
directly and is **not** gated — browsing, copying and deleting inside a place
from the browser is the owner's own action on his own server.

**The store is the live truth.** The provider re-reads the place store on every
place document call, never once per process: a place keeps its `net<id>` root
when edited, so a cached table would serve the old authority, and a removed-then-
reused id could pair an old authority with a new place's secret.

## Risks

- SMB has faced no provider round-trip at all yet (read or write): no SMB read
  has hit a server, so the transport is **not published** until the operator's
  `blazer` password enables one read round-trip; write is enabled only after
  that plus the write round-trip.
- First provider access before any pane connect fails closed on an unknown key.
- Latency is bounded by fs-net's 5 s connect / 30 s per op; there is no separate
  provider deadline (follow-up).
- MaterialFiles stores passwords in plain private prefs; we match the storage
  class, not its logging freedom.

## Verification

- Host: place encode/decode + migration, proto/authority parsing, secret keying,
  DocIds network (relative, canonical), provider routing by kind, auth-order
  helper, known_hosts path.
- Device: add an SMB place for `DDRXT4` and an SFTP place; both appear in the
  picker and in another app's picker; pick a document, a tree, create a file,
  open a `net<id>:` initial URI; pane B opens at comrade home; provider
  read/write round-trip per transport; comrade off → row state, pane A unaffected.
