# 17 — Device checks for the provider work (notes)

Not a review. Collected commands and traps from the first real device run of our own
DocumentsProvider (phase 1, 2026-11-29 21:20-21:30).

## Querying the provider from the host

The provider is guarded by `MANAGE_DOCUMENTS`, which only the system picker holds. The
`shell` user does not, so every query runs through `su`:

```sh
adb shell su -c "content query --uri content://com.android.documentsui.doc/root"
adb shell su -c "content query --uri content://com.android.documentsui.doc/document/sd:/children"
adb shell su -c "content read --uri content://com.android.documentsui.doc/document/<docId>"
```

Root document ids are the docId of the root folder itself, e.g. `sd:` and `dl:`; the
children URI is `…/document/<docId of the root>/children` (not `…/root/<name>/children`).

## Trap: `su` allocates a pty and rewrites `\n` → `\r\n`

`adb exec-out "su -c 'content read …'"` is NOT binary-safe. Every LF becomes CRLF, so a
14.9 MB APK read back as 15,115,631 bytes with a different md5 — a fake failure.

Proof:

```
adb exec-out 'printf "a\nb"'            | od -c   ->  a  \n  b          (3 bytes)
adb exec-out "su -c 'printf \"a\nb\"'"  | od -c   ->  a  \r  \n  b      (4 bytes)
adb exec-out "su -c 'cat file'"         | od -c   ->  ...  \r  \n
adb exec-out "cat file"                 | od -c   ->  ...  \n
```

Correct method for byte-exact checks: redirect on the device, hash there.

```sh
adb shell su -c "content read --uri content://…/document/<docId> > /data/local/tmp/out.bin; md5sum /data/local/tmp/out.bin /sdcard/…/source.bin"
```

Both hashes matched for the 14,943,669-byte file (`5792d257444b59560b75890f0ea51ee5`).

## Provider checks that are easy to get wrong

- **DocId canonicality is observable from the host.** For a directory that exists, the
  canonical id answers and a non-canonical alias of the same bytes does not:
  `sd:RG93bmxvYWQ` (Download) returns a row; `sd:RG93bmxvYWR`, the same bytes with the
  unused trailing bits set, returns `No result found.`
- **`/sdcard` has no symlinks.** `ln -s` on `/storage/emulated/0` fails with
  `Function not implemented` (FUSE). The provider's symlink-containment rule therefore
  cannot be exercised through the `sd`/`dl` roots on the device; it needs a real
  filesystem, i.e. a root/net root once those are published.

## Rollback

Before installing a new build, the installed APK is copied on-device:

```sh
adb shell su -c "cp <pm path base.apk> /sdcard/blazer-test/backup-<version>.apk"
```

Way back: `adb install -r /sdcard/blazer-test/backup-<version>.apk` (needs the
`BLAZER_SYSAPP_INSTALL_OK=1` gate like any raw install of this app).

The sanctioned tool is `blazer-sysapp-update` (`install <pkg> <apk>` / `rollback <pkg>` /
`state <pkg>`), but its `install` refuses any package without a row in
`crDroid/device/google/blazer-secur/APPS_MANIFEST.md` — and `com.android.documentsui` is
**not** in that manifest, because this app ships as the APatch overlay module, not as a
ROM prebuilt. So for this app the raw `adb install -r` with the gate is the current path;
adding the manifest row belongs to the ROM promotion flow, not to the test loop.
`blazer-sysapp-update rollback com.android.documentsui` does work in any case (it is a
plain `cmd package uninstall-system-updates`), and lands on the system layer — i.e. the
overlay copy described below, stale until a reboot.

## Two layers: `/data/app` update vs the APatch module overlay

Both exist and they are not the same copy:

```
/data/app/~~…/com.android.documentsui-…/base.apk         the test loop, wins over system
/system/priv-app/DocumentsUI/DocumentsUI.apk             APatch/hybrid_mount overlay
```

The overlay comes from `/data/adb/modules/blazer_documentsui/system/priv-app/DocumentsUI/`
(`KSU /system/priv-app overlay ro …` in `/proc/mounts`). Installing to `/data/app`
(`adb install -r`) is the normal test path: reversible, no reboot, ROM layer untouched.

**The mounted overlay can go stale.** Observed 2026-11-29: the mount pins the inode that
existed when it was mounted (03:38, md5 `22a39e33…`) while the module file was replaced in
place later (03:41, md5 `5792d257…`) — same size, different inode, so `md5sum` of the two
paths disagree and `cmp` reports ~947k differing bytes. If the `/data/app` update were
removed before a reboot, the fallback would be the older build. A reboot rebuilds the
overlay from the module dir. Promotion into the module stays a separate gated flow
(`70-crdroid-rom.md`), and the module must be disabled before any OTA.
