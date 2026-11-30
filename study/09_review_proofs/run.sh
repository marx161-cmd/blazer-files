#!/usr/bin/env bash
# Review proofs for study/09_review_android_step3_fixes.md.
#
# Same method as study/08_review_proofs/run.sh: the Java programs are compiled
# against the app's OWN compiled Kotlin classes (devDebug) and run on the JVM
# with the host build of libblazer_fs_core.so (the JNI layer the unit tests
# load).  Android-only classes (Core, Transfers, PaneFragment, PaneActivity)
# cannot load on a plain JVM; where a proof needs one of their lines, that
# line is reproduced verbatim with its file:line in the comment.
#
# Prerequisite (once): from android/
#   ANDROID_HOME=/home/comrade/Android/Sdk nice -n 15 ./gradlew :app:assembleDevDebug :app:testDevDebugUnitTest
#
# Usage: study/09_review_proofs/run.sh [work-dir]
# Fixtures are created fresh under the work dir (default: mktemp -d) and left
# in place.  Nothing outside the work dir is touched.
set -uo pipefail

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
javac -nowarn -d "$out" -cp "$cp" "$here"/src/*.java || exit 2

run() {
    local name="$1" dir="$2"
    echo
    echo "==================== $name  (work dir: $dir)"
    java -Djava.library.path="$libdir" -cp "$out:$cp" "$name" "$dir"
    echo "[$name exit $?]"
}

for p in p5 p6 p7 p8 p9 p10 p11; do mkdir -p "$work/$p"; done

run P5_DeleteMoveChain "$work/p5"
run P6_SearchHits "$work/p6"
run P7_QuestionsCurrent "$work/p7"

# P8 needs a name that is not valid UTF-8 plus its U+FFFD look-alike.
printf 'victim' > "$work/p8/$(printf 'a\377.txt')"
printf 'precious' > "$work/p8/$(printf 'a\357\277\275.txt')"
echo; echo "p8 before:"; ls "$work/p8" | od -c | head -4
run P8_NonUtf8Current "$work/p8"
echo "p8 after:"; ls "$work/p8" | od -c | head -6

run P9_InvisibleSelection "$work/p9"
run P12_PathRulesEmptySegments "$work"
# 19,000 empty files in the work dir; prints main-thread timings.
run P11_RevalidateCost "$work/p11"

# Expected to ABORT (heap corruption): run last, in its own JVM, with core
# dumps off and the JVM crash log kept inside the work dir.
echo
echo "==================== P10_SearchDoubleFree  (work dir: $work/p10)"
( ulimit -c 0
  cd "$work/p10" && java -XX:-CreateCoredumpOnCrash -XX:ErrorFile="$work/p10/hs_err_%p.log" \
      -Djava.library.path="$libdir" -cp "$out:$cp" P10_SearchDoubleFree "$work/p10/tree" 2>&1 | tail -6 )
echo "[P10_SearchDoubleFree exit ${PIPESTATUS[0]} - an abort here (134) CONFIRMS the double free]"
