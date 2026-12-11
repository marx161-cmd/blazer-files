# Blazer Files

A file manager for one rooted Pixel 10 Pro ("blazer", crDroid 16), written as a Rust core
(`rust/`: local, root, SMB, SFTP and Immich places, archives, a job queue, sorting) with a thin Android UI
(`android/`). It also replaces the system file picker (DocumentsUI's pick intents).

- `SPEC.md` — what it does; `STATE.md` — build state, newest on top; `study/` — notes on the AOSP
  DocumentsUI and other file managers read while designing it.
- Build: `cd android && ./gradlew assembleRelease` (the Rust core is cross-compiled for aarch64 by the
  Gradle build).

Licence: GPL-3.0-only (see `LICENSE`). Reused third-party material (twig, crDroid DocumentsUI,
AndroidX, the Daemon icon set, vendored `smb-rs` crates) is listed with its licence in
[`android/NOTICE`](android/NOTICE).

Built for my own phone; proof of concept, not maintained.
