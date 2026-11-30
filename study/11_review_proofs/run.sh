#!/usr/bin/env bash
# Review proofs for study/11_review_root_and_fixes2.md.
#
# Rust proofs (P1-P4) build a small crate that depends on the real fs-root /
# fs-backend / fs-local crates by path, and a daemon `rootd` whose main is
# byte-for-byte android/rust-jni/src/bin/blazer_rootd.rs (fs_root::serve on
# stdin/stdout).  Everything runs as the current user over pipes; nothing uses
# su, sudo or the phone.  The Java proof (P13) uses the app's compiled devDebug
# classes and the host JNI library, like study/09_review_proofs.
#
# Prerequisite for P13 (once): from android/
#   ANDROID_HOME=/home/comrade/Android/Sdk nice -n 15 ./gradlew :app:assembleDevDebug :app:testDevDebugUnitTest
#
# Usage: study/11_review_proofs/run.sh [work-dir]
# All fixtures and the cargo target dir go under the work dir (default:
# mktemp -d).  Nothing is deleted; nothing outside the work dir is written.
set -uo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
proj="$(cd "$here/../.." && pwd)"
work="${1:-$(mktemp -d)}"
mkdir -p "$work/fixtures" "$work/jclasses" "$work/p13"

export CARGO_TARGET_DIR="$work/target"
( cd "$here" && nice -n 15 cargo build --offline -q ) || { echo "proof crate failed to build"; exit 2; }
bin="$CARGO_TARGET_DIR/debug"

echo "==================== P1 handle reuse after a daemon restart"
"$bin/p1_handle_reuse" "$work/fixtures"
echo
echo "==================== P2 recursive root delete vs a swapped symlink"
"$bin/p2_remove_tree_swap" "$work/fixtures"
echo
echo "==================== P3 client vs a misbehaving daemon (takes ~15 s)"
timeout 60 "$bin/p3_client_hangs"
echo
echo "==================== P4 crafted frames into the real daemon"
timeout 120 "$bin/p4_crafted_frames" "$work/fixtures"

classes="$proj/android/app/build/intermediates/built_in_kotlinc/devDebug/compileDevDebugKotlin/classes"
libdir="$proj/android/rust-jni/target/debug"
stdlib="$(ls "$HOME"/.gradle/caches/modules-2/files-2.1/org.jetbrains.kotlin/kotlin-stdlib/2.3.21/*/kotlin-stdlib-2.3.21.jar 2>/dev/null | head -1)"
if [ -d "$classes" ] && [ -f "$libdir/libblazer_fs_core.so" ] && [ -n "$stdlib" ]; then
    echo
    echo "==================== P13 JobSources.build cost (19,000 files)"
    javac -nowarn -d "$work/jclasses" -cp "$classes:$stdlib" "$here"/java/*.java &&
        nice -n 10 java -Djava.library.path="$libdir" -cp "$work/jclasses:$classes:$stdlib" P13_JobSourcesBuildCost "$work/p13"
else
    echo "P13 skipped: run the gradle prerequisite first"
fi
echo
echo "work dir: $work"
