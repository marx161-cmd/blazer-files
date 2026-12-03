#!/usr/bin/env bash
# Review proofs for study/19_review_core_net_archive_sort.md.
#
# A small crate that depends on the real fs-* crates by path.  Test names say
# what a pass means: fixed_* = fix verified, bug_* = defect reproduced,
# measure_* = read the printed number.
#
# Usage: study/19_review_proofs/run.sh [tree] [suites]
#   tree:   "live"      = the working tree (rust/ as it is on disk, default)
#           "committed" = HEAD's rust/ exported with `git archive` into
#                         target/committed-tree (nothing in the repo changes;
#                         use it when another session has uncommitted edits)
#   suites: comma list of rerun10,new19,live19 (default rerun10,new19).
#           live19 needs BLAZER_NET_TESTS=1 and the environment below.
#
# live19 environment (never put the values in a file):
#   SMB_USER / SMB_PASSWORD  exported from ~/.config/blazer-files/smb.env, e.g.
#       set -a; . ~/.config/blazer-files/smb.env; set +a
#   RV19_SFTP_PORT / RV19_SFTP_KEY  a throwaway user sshd on 127.0.0.1 (see the
#       review doc, section "How to run"); RV19_SFTP_USER defaults to $USER.
#
# Heavy: serialise with other cargo users and keep it niced, e.g.
#   flock <lock> systemd-run --user --scope -p MemoryMax=8G -p MemorySwapMax=1G \
#       --unit=blazer-rv-N nice -n 19 study/19_review_proofs/run.sh
set -uo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
proj="$(cd "$here/../.." && pwd)"
tree="${1:-live}"
suites="${2:-rerun10,new19}"
crate="$here"
export CARGO_TARGET_DIR="$here/target"

if [ "$tree" = committed ]; then
    exp="$here/target/committed-tree"
    mkdir -p "$exp"
    ( cd "$proj" && git archive HEAD rust ) | tar -x -C "$exp"
    crate="$here/target/committed-crate"
    mkdir -p "$crate/tests/common"
    cp "$here/Cargo.lock" "$crate/"
    cp "$here"/tests/*.rs "$crate/tests/"
    cp "$here/tests/common/mod.rs" "$crate/tests/common/"
    sed "s|$proj/rust/|$exp/rust/|g" "$here/Cargo.toml" > "$crate/Cargo.toml"
    export CARGO_TARGET_DIR="$here/target/committed-target"
    echo "tree: HEAD $(cd "$proj" && git rev-parse --short HEAD) exported to $exp"
else
    echo "tree: working tree $proj/rust (git status of rust/:)"
    ( cd "$proj" && git status --short rust | sed 's/^/    /' )
fi

for s in ${suites//,/ }; do
    echo "==================== $s"
    ( cd "$crate" && cargo test --release --offline -q --test "$s" -- --test-threads=1 --nocapture 2>&1 ) \
        | grep -v '^\s*Compiling'
done
