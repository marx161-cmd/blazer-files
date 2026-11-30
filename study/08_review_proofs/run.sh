#!/usr/bin/env bash
# Review proofs for study/08_review_android_step3.md.
#
# Compiles the Java proofs against the app's OWN compiled Kotlin classes
# (devDebug) and runs them on the JVM with the host build of
# libblazer_fs_core.so, i.e. the same JNI layer the unit tests load.
#
# Prerequisite (once): from android/
#   ANDROID_HOME=/home/comrade/Android/Sdk nice -n 15 ./gradlew :app:assembleDevDebug :app:testDevDebugUnitTest
#
# Usage: study/08_review_proofs/run.sh [work-dir]
# Work dirs are created fresh under the given dir (default: mktemp -d) and are
# left in place (nothing is removed by this script).
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
proj="$(cd "$here/../.." && pwd)"
classes="$proj/android/app/build/intermediates/built_in_kotlinc/devDebug/compileDevDebugKotlin/classes"
libdir="$proj/android/rust-jni/target/debug"
stdlib="$(ls "$HOME"/.gradle/caches/modules-2/files-2.1/org.jetbrains.kotlin/kotlin-stdlib/2.3.21/*/kotlin-stdlib-2.3.21.jar | head -1)"
work="${1:-$(mktemp -d)}"
out="$work/classes"
mkdir -p "$out"

[ -f "$libdir/libblazer_fs_core.so" ] || { echo "host .so missing: run the gradle test task first"; exit 2; }
[ -d "$classes" ] || { echo "app classes missing: run assembleDevDebug first"; exit 2; }

cp="$classes:$stdlib"
javac -nowarn -d "$out" -cp "$cp" "$here"/src/*.java

run() {
    local name="$1" dir="$2"
    echo
    echo "==================== $name  (work dir: $dir)"
    if java -Djava.library.path="$libdir" -cp "$out:$cp" "$name" "$dir"; then
        echo "[$name exit 0]"
    else
        echo "[$name exit $?]"
    fi
}

mkdir -p "$work/p1" "$work/p2" "$work/p3" "$work/p4"

run P1_RowPathIsParent "$work/p1"
run P2_PhantomSnapshots "$work/p2"
run P3_StuckQuestion "$work/p3"

# P4 needs a file whose name is not valid UTF-8, plus the U+FFFD look-alike.
: > "$work/p4/$(printf 'a\377.txt')"
printf 'precious' > "$work/p4/$(printf 'a\357\277\275.txt')"
echo
echo "p4 before (raw names, od):"; ls "$work/p4" | od -c | head -4
run P4_NonUtf8WrongFile "$work/p4"
echo "p4 after (raw names, od):"; ls "$work/p4" | od -c | head -4
