#!/usr/bin/env bash
# Review proofs for study/12_review_root_fixes.md.
#
# Rust proofs (Q1-Q6) build a small crate that depends on the real fs-root /
# fs-backend / fs-local crates by path, and a daemon `rootd` whose main is
# byte-for-byte android/rust-jni/src/bin/blazer_rootd.rs (the binary Gradle
# ships).  `fake12` is a misbehaving daemon (hang / die).  Everything runs as
# the current user over pipes; nothing uses su, sudo, adb or the phone.
# Q7 runs PathDanger from the app's compiled devDebug classes (gradle
# :app:testDevDebugUnitTest once first).
#
# Usage: study/12_review_proofs/run.sh [work-dir]      (~4 minutes: Q3 uses the
# production 30 s / 120 s deadlines).  Fixtures and the cargo target dir go under
# the work dir (default: mktemp -d).  Nothing outside the work dir is written.
set -uo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
proj="$(cd "$here/../.." && pwd)"
work="${1:-$(mktemp -d)}"
mkdir -p "$work/fx" "$work/jc"

export CARGO_TARGET_DIR="$work/target"
( cd "$here" && nice -n 15 cargo build --offline -q ) || { echo "proof crate failed to build"; exit 2; }
bin="$CARGO_TARGET_DIR/debug"

echo "==================== Q1 daemon restart mid-write / mid-move (R1)"
timeout 600 nice -n 10 "$bin/q1_restart" "$work/fx"
echo
echo "==================== Q2 strict walk vs live symlink swaps (R2)"
timeout 900 nice -n 10 "$bin/q2_strict" "$work/fx"
echo
echo "==================== Q3 deadlines, cancel, teardown (R4/R5)"
timeout 600 "$bin/q3_cancel" "$work/fx"
echo
echo "==================== Q4-Q6 handle leak, routing, idle shutdown"
timeout 300 "$bin/q4_handles_routing" "$work/fx"

classes="$proj/android/app/build/intermediates/built_in_kotlinc/devDebug/compileDevDebugKotlin/classes"
stdlib="$(ls "$HOME"/.gradle/caches/modules-2/files-2.1/org.jetbrains.kotlin/kotlin-stdlib/2.3.21/*/kotlin-stdlib-2.3.21.jar 2>/dev/null | head -1)"
if [ -d "$classes" ] && [ -n "$stdlib" ]; then
    echo
    echo "==================== Q7 PathDanger on the compiled class"
    javac -nowarn -d "$work/jc" -cp "$classes:$stdlib" "$here"/java/*.java &&
        java -cp "$work/jc:$classes:$stdlib" Q7_PathDanger
else
    echo "Q7 skipped: run the gradle prerequisite first"
fi
echo
echo "work dir: $work"
