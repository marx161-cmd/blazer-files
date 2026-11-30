#!/usr/bin/env bash
# Review proofs for study/14_review_root_fixes3.md.
#
# A small crate that depends on the real fs-types / fs-backend / fs-root
# crates by path.  `rootd` is byte-for-byte android/rust-jni/src/bin/blazer_rootd.rs
# (the main Gradle ships as libblazer_rootd.so).  `fake14` is an instrumented /
# misbehaving daemon (mode = program name, fake14-<mode>).  Everything runs as
# the current user over pipes; nothing uses su, sudo, adb or the phone.
# F runs PathDanger from the app's compiled devDebug classes.
#
# Usage: study/14_review_proofs/run.sh [work-dir] [only]
#   work-dir: fixtures + cargo target dir (default: mktemp -d).  Nothing outside
#             it is written.  Needs ~1.5 GB free and a few hundred thousand inodes.
#   only:     a comma list of groups to run: A,B,C,F (default all; ~4 minutes).
set -uo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
proj="$(cd "$here/../.." && pwd)"
work="${1:-$(mktemp -d)}"
only="${2:-A,B,C,F}"
mkdir -p "$work/fx" "$work/jc"
want() { [[ ",$only," == *",$1,"* ]]; }

export CARGO_TARGET_DIR="$work/target"
( cd "$here" && nice -n 15 cargo build --offline -q ) || { echo "proof crate failed to build"; exit 2; }
bin="$CARGO_TARGET_DIR/debug"
cmp -s "$proj/android/rust-jni/src/bin/blazer_rootd.rs" "$here/src/bin/rootd.rs" \
    && echo "rootd.rs == the shipped blazer_rootd.rs" \
    || echo "WARNING: rootd.rs differs from android/rust-jni/src/bin/blazer_rootd.rs"

if want A; then
    echo "==================== A  client: routing, abandon, death, generations, leaks"
    timeout 600 nice -n 10 "$bin/p_client" "$work/fx"
fi
if want B; then
    echo
    echo "==================== B  cancel of root deletes/copies, parent death (N1)"
    timeout 900 nice -n 10 "$bin/p_cancel" "$work/fx"
    B5_N=10 timeout 300 nice -n 10 "$bin/p_cancel" "$work/fx" b5 | sed 's/^RESULT B5:/RESULT B5 (control, 10 queued):/'
fi
if want C; then
    echo
    echo "==================== C/D/E  fd-based attrs (N2), FIFO race (N7), inheritance (N9)"
    timeout 300 nice -n 10 "$bin/p_attrs" "$work/fx"
    echo
    echo "C4  path-based attribute calls left in the root daemon's code (expect only /proc/self/fd/N forms):"
    rg -n 'chmodat|chownat|lchown|chown\(|setxattr|lsetxattr|utimensat|set_permissions' "$proj/rust/crates/fs-root/src" \
        | rg -v '^\S+:\s*\d+:\s*//' || true
fi
if want F; then
    classes="$proj/android/app/build/intermediates/built_in_kotlinc/devDebug/compileDevDebugKotlin/classes"
    stdlib="$(ls "$HOME"/.gradle/caches/modules-2/files-2.1/org.jetbrains.kotlin/kotlin-stdlib/2.3.21/*/kotlin-stdlib-2.3.21.jar 2>/dev/null | head -1)"
    echo
    if [ -d "$classes" ] && [ -n "$stdlib" ]; then
        echo "==================== F  PathDanger on the compiled class"
        mkdir -p "$work/fx/java"
        javac -nowarn -d "$work/jc" -cp "$classes:$stdlib" "$here"/java/*.java &&
            java -cp "$work/jc:$classes:$stdlib" F_PathDanger "$work/fx/java"
    else
        echo "F skipped: run gradle :app:compileDevDebugKotlin first"
    fi
fi
echo
echo "work dir: $work"
