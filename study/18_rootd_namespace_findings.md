# 18 — Root daemon namespaces (device findings, 2026-11-29 23:40-23:50)

Context: phase 2a published `termux`, `apps`, `root`, `tmp` through the provider. `root`
and `tmp` worked; `apps` showed 2 packages; everything under
`/data/data/com.termux/files/home` returned `not-found: /data/data/com.termux/files`.

## The app's mount namespace is reduced

The installed app is `com.android.documentsui`, uid **10251**. Zygote gives app processes
a mount namespace where `/data/data` is a bind/tmpfs with only the app's own dirs:

```
pid=$(pidof com.android.documentsui)
su -c "nsenter -t $pid -m -- ls /data/data"
  com.android.documentsui
  com.google.android.gms
su -c "ls /data/data"            # adb shell: init's namespace
  ... 657 entries including com.termux
```

`blazer-rootd` is spawned by the app through `su`, so it inherits that namespace. That
is the whole cause of the first failure: uid 0 in a namespace that has no `com.termux`.

## setns helps, but is not enough

The daemon now calls `setns(open("/proc/1/ns/mnt"), CLONE_NEWNS)` before serving, and
`/proc/<daemon pid>/ns/mnt` then equals init's. `apps:` went from **2 to 654** entries —
the fix does work for `/data/data` itself.

But `.../files/home` still failed with `not-found: .../files`.

## Reproduction matrix (controller, 2026-11-29 23:45)

Tools (sources in `/tmp/opencode`, binaries pushed to `/data/local/tmp`):
`probe_walk` (O_PATH|O_DIRECTORY|O_NOFOLLOW component walk), `probe_ns` (setns then walk,
optional chroot), `rootd_client` (spawns the daemon, sends HELLO + OP_LIST, decodes the
error frame: kind, message, path).

| Daemon start | setns | chroot | `.../files/home` |
|---|---|---|---|
| direct from adb shell (init ns) | n/a | n/a | ok, 342 entries |
| from shell, daemon setns | yes | no | ok, 342 entries |
| client started in app ns via `nsenter`, daemon setns | yes | no | ok, 342 entries |
| same, daemon `BLAZER_ROOTD_NO_SETNS=1` | no | no | **ERROR NotFound path=`.../files`** — exactly the app's error |

The last row is the app's symptom, and it comes from the walk failing at the `com.termux`
component, which is absent in the app's namespace. So the app's daemon is still *resolving
paths as if* it were in the app namespace even though `/proc/<pid>/ns/mnt` says init.

## Hypothesis being tested

`setns(CLONE_NEWNS)` changes the mount namespace but **not** the process's `fs->root`.
The daemon is forked by the app, so its `fs->root` is a mount object from the *app's*
namespace; path walks start there and mount crossing is keyed by the (parent mount,
dentry) pair, which can still find the old per-app mounts. Probes started from an adb
shell never show it because their `fs->root` already belongs to init's namespace.

Fix under test: `setns` → `chroot("/")` → `chdir("/")`, which re-roots resolution in the
new namespace. Startup diagnostics are gated on the presence of
`/data/local/tmp/blazer-rootd.debug` and append to `/data/local/tmp/blazer-rootd.log`
(setns errno, chroot errno, own ns link).

## What the first diagnostic build showed (23:53)

The daemon logs `pid=13060 setns=ok chroot=ok mnt_ns=mnt:[4026534301]` — so both calls
succeed and the namespace is init's. `chroot("/")` cannot change anything by design (it
resolves `/` against the current root), so this proves only that neither call errored.

One daemon (`13060`) serves both of these, back to back:

| request | result |
|---|---|
| `list /data/data` | 654 entries |
| `list /data/data/com.termux` | ok |
| `list /data/data/com.termux/files` | ok, shows `home` |
| `list /data/data/com.termux/files/home` | `NotFound`, path `/data/data/com.termux/files` |

Per `strict.rs`, the error path is the **parent**, so `open_dir_strict("/data/data/com.termux/files")`
failed — the O_PATH|O_DIRECTORY|O_NOFOLLOW walk — while the previous call opened the same
directory with `O_RDONLY|O_DIRECTORY|O_NOFOLLOW` successfully. That asymmetry is the
current lead: the failing component is one that is only walked with `O_PATH` in this
call, not in the listing call that just succeeded.

Next diagnostic: log the failing component and errno inside `open_dir_strict`, plus
`statx` mount ids of `/`, `/data/data`, `.../com.termux`, `.../files`, `.../files/home`
at daemon startup.

## The actual cause of the `termux:` failure: `local_route` (23:58)

Not the namespace, and not the walk. `RootBackend::local_route`
(`rust/crates/fs-root/src/client.rs:444`, comment "R10") sends a hard-coded list of
prefixes to the client's **own `LocalBackend`** instead of the daemon, and two entries are

```
/data/data/com.termux/files/home
/data/user/0/com.termux/files/home
```

That list was written when the plan assumed the app shares `android.uid.system` with
Termux (the `dev` flavour does). The installed `system` flavour is uid 10251, so those
paths are **never** readable by the app — and the request is served by the app process,
in its zygote mount namespace (no `com.termux`), never reaching `blazer-rootd`.
`fs-local` puts the *parent* path on the error, which is why the message said
`.../files`.

Proof (host, no daemon): with a **nonexistent** daemon binary the path still returned
entries, `.../homework` was hijacked too (raw byte prefix, not segment-aware), and
`.../hom` correctly failed with "root daemon binary missing". The daemon's walk log
stayed silent for exactly that path.

Consequences: every root that yields that absolute path was affected — `termux:`,
`apps:<com.termux>…`, `root:data/data/com.termux/…`. This is why `setns`, `chroot` and
component-level walks all looked innocent: the daemon was never asked.

Fix (in progress): route the Termux prefixes locally **only when the process can actually
read them** (probe `metadata` once), and make prefix matching segment-aware so
`/data/data/com.termux/files/homework` and `/storage/emulated/0xyz` stop matching.

Lessons: a hard-coded "the app can read this, skip root" table is a hidden privilege
assumption. The earlier `setns` fix was still necessary (it took `apps:` from 2 to 654
entries), but the `termux:` symptom had a second, unrelated cause.

## How to talk to the daemon without the app

`rootd_client <daemon> <dir>...` forks the daemon on pipes and speaks the frame
protocol directly: `u32 le length | op u8 | id u32 | body`; HELLO is `op 0x01` with a
`u16 le` protocol version (currently 3), LIST is `op 0x11` with a blob (`u32 len` +
path bytes). Replies have `0x80` set; errors are `0x7f` with `u32 kind, blob(msg),
blob(path)`. This is the fastest way to separate "daemon can do it" from "the app sends
something else" — it proved the daemon binary itself is fine.

## Device hygiene learned here

- **The phone has no PIN/password right now (2026-11-29).** If the screen is off, wake
  and unlock it rather than waiting:
  `adb shell input keyevent KEYCODE_WAKEUP && adb shell wm dismiss-keyguard`
  (a swipe-up also works). Still avoid blind taps: screenshot first, tap what you saw.
- `su -c` allocates a pty: never pipe binary through `adb exec-out su -c …` (see study 17).
- A tap on the pane's top-left icon opened a floating video player; closing it and
  force-stopping the picker left the phone as found.
- `/sdcard` has no symlinks (`ln -s` → `Function not implemented`), so provider symlink
  containment cannot be tested there.
