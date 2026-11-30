TEMP DIAG (all tagged, all marked `// TEMP DIAG (remove)`, no behaviour change): `provider/ProviderIo.kt` logs `list`/`stat`/`openRead` as `BlazerProvIo: <method> loc=<lowercase hex, no separators>` before the native call and `… ok` / `… err code=<code> text=<text>` after; `provider/BlazerDocumentsProvider.kt` logs `rootChildren`/`openRoot`/`queryDocument` as `BlazerProvDoc: <where> id=<documentId> root=<rootId> path=<hex(absPathBytes)>`. Nothing else changed; `DocIds`, the JNI layer and the manifest are untouched.

APK: `android/app/build/outputs/apk/system/release/app-system-release.apk`, 14,977,861 B, 2026-11-29 23:46:44, md5 `e06750ddb953d797017865f29f1b13e2` — both tags are present in its dex (`unzip -p … classes*.dex | strings` → `BlazerProvDoc`, `BlazerProvIo`).

```
cd /home/comrade/builds/android/blazer-documentsui/android && nice -n 15 ./gradlew test --rerun-tasks
> Task :app:testDevDebugUnitTest
> Task :app:testSystemDebugUnitTest
> Task :app:test
BUILD SUCCESSFUL in 21s
   Dev: 155 tests, 0 failures, 0 errors, 1 skipped
   System: 155 tests, 0 failures, 0 errors, 1 skipped

nice -n 15 ./gradlew assembleSystem
> Task :app:cargoNdkArm64
> Task :app:lintVitalSystemRelease
> Task :app:assembleSystem
BUILD SUCCESSFUL in 8s
```

Grep on device: `adb logcat -s BlazerProvIo BlazerProvDoc` — a failing `termux:` directory should show `BlazerProvDoc: rootChildren … ` (or `openRoot`/`queryDocument`) with the path hex, immediately followed by `BlazerProvIo: list loc=…` and either `list ok …` or `list err code=… text=…`.
