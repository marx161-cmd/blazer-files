# Review of SPEC.md (Claude, 2026-11-26, a quick read; nothing built, nothing measured)

Verdict: worth trying, in a smaller first cut. The Rust core + host tests + APatch overlay for iteration are sound.
The risk is doing four projects at once (system picker fork, file manager, SMB provider, Immich provider).

## Suggested order (each step useful on its own, risk rising only at the end)
1. MEASURE where the stock picker is slow first (cold open, listing a 5k-file folder, thumbnails, a provider that hangs).
   If most of it is provider IPC / thumbnails, a Rust core does not fix it.
2. The two providers (comrade SMB, Immich) as a SEPARATE small APK with the Rust core. They then show up in every
   app's picker at once, and the system picker is untouched. = most of Milestone 2.
3. The power-user file manager as its OWN package on the same core (replaces MiXplorer) -- still no system risk.
4. Only then fork `com.android.documentsui` and swap the picker.

## Points to check in the spec
- io_uring: Android blocks it for apps by seccomp. Drop it; `copy_file_range` / `sendfile` are fine.
- "Rewrite the browser in Compose" and "preserve DocumentsUICustomization resource ids for the RRO" pull against each
  other: a Compose UI does not read those resources. Decide: keep the View UI + overlay, or Compose + own theming.
- The speed claim (Java streams over FUSE) holds only for LOCAL paths the app may open directly (bypassing FUSE via
  /data/media needs the privileged identity). Listings from OTHER providers (Termux, Plenum) stay Binder cursors.
- `pavao` wraps libsmbclient (a C library to cross-compile for Android); the pure-Rust `smb` crate avoids that but is
  younger. Pick after a 1-hour spike on comrade.
- Seekable streaming through `ProxyFileDescriptorCallback` goes through FUSE again and has had hangs on this phone
  (memory: "storage hang = FUSE abort"). Test with a multi-GB video early.
- The 350 ms tailnet probe must be asynchronous and cached; `queryRoots()` must never wait on it.
- Blast radius: this package IS every app's open / save dialog. Keep the APatch overlay as the only delivery until it
  has run for days; know the way back without a working picker (adb / Termux: disable the module).
- Fork upkeep: every crDroid rebase touches DocumentsUI; the more of the 59k lines are kept, the more merge work.

## Addition, same night (user: "the cleanest way ... take the open source Android file picker ... and basically rewrite
it in Rust ... the same interfaces in Rust that the Android file picker has, then everything works")
Agreed in spirit: a CLEAN REWRITE against the picker's contract instead of forking and stripping 59k lines. Limit: the
contract is made of Android framework objects, which only exist on the Java side -- Activities named in the manifest
with intent filters (OPEN_DOCUMENT, CREATE_DOCUMENT, OPEN_DOCUMENT_TREE, GET_CONTENT through the trampoline, browse /
manage-storage launches; extras: allow multiple, MIME types, initial URI, local only, title), the RESULT (content://
URIs of the chosen provider + read / write / persistable / prefix grants, which needs MANAGE_DOCUMENTS), and the talk to
every DocumentsProvider through ContentResolver (roots, children, search, create, delete, rename ...). Rust cannot own
those directly; it would call back into Java for each. So the clean form = a THIN Kotlin shell that only translates
(intent -> request, provider cursors -> one buffer, choice -> result with grants) and ALL logic, state and the view
model in Rust. First deliverable for this route: a CONTRACT TEST app that fires every intent variant at the stock
picker and records what comes back; the rewrite is done when the same tests pass (CTS has DocumentsUI / SAF tests to
borrow from).

## The user's final shape (same night): "we don't need to write that. That is the Android File Picker. Then we just take
the Android File Picker's face and rip out everything behind it."
= keep AOSP DocumentsUI's own boundary code (the activities, intent parsing, result + grants, access to the providers'
roots), which is already correct, and replace what is behind it with the Rust core. No shell to write, no contract to
re-derive. Claude agrees; consequences: (1) the work starts by finding the CUT LINE in the AOSP source, because face and
insides are tangled there (BaseActivity / Injector / State / DirectoryFragment / Model / the loaders): proposal = keep
`picker/`, the activities, `State` (intent parsing), roots / providers access and, at first, the existing list VIEWS;
replace the directory Model + loaders + sorting, search, the file-operation service's copy / move / delete jobs, archives;
(2) keeping the existing views first also keeps the theme overlay working and puts the Compose question off;
(3) it builds in the ROM tree with Soong, as the spec says. First step: a map of DocumentsUI's source by "face / behind".

## What to borrow from the three cloned apps (user, 2026-11-26, recalled from the 11-20 discussion that was never written down)
`~/builds/android/filemanagers/`: **MaterialFiles** = "the solid overall plumbing" (file-system / provider layer);
**twig** = "a really good UI we can borrow from" (dual-pane, one tree for all sources, plain Kotlin + XML views);
**FilePipe** = an automatic file sorter (a feature idea, not a base). Check each one's licence before taking code
(Material Files is GPL-3.0 as far as Claude remembers -- verify in the repo; twig has a LICENSE-EXCEPTIONS.md and a CLA).
