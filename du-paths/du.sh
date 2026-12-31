#!/usr/bin/env bash
# du.sh: measures all-du-path and all-edge coverage of the clusters where defects gather.
#
#   du.sh sync              copy the working tree, instrument the cluster files, build the tests
#   du.sh run               run the tests and record every du-path they execute
#   du.sh rep [-v] [filter] report coverage; -v lists the missing paths
#   du.sh check [filter]    all three
#   du.sh dump fn...        print the graph of each function, with its node numbers
#   du.sh pin               stamp rules.txt with today's graphs, once its rules are reviewed
#   du.sh bounds [-v] [filter]  3-point boundary coverage: every integer comparison seen with its
#                           sides one apart, equal, and one apart the other way. -v lists them all
#   du.sh rebound [-v] [filter] the bounds report again, from the last run
#   du.sh pin-bounds        stamp bounds.txt with today's functions and constants
#
# Works on a copy under target/du-paths and never edits the checkout. Set DU_JOBS
# to build with more than two jobs. One command runs at a time, since they share
# that folder: a second one says so and waits.
set -euo pipefail
D=$(cd "$(dirname "$0")" && pwd)
R=$(git -C "$D" rev-parse --show-toplevel)
C=$R/target/du-paths
T=$C/tree
export CARGO_BUILD_JOBS=${DU_JOBS:-2} CARGO_PROFILE_DEV_OPT_LEVEL=1 CARGO_PROFILE_DEV_DEBUG=0
TOOL=$C/tool/release/dutool

FILES=(models/src/world/traps.rs models/src/world/ice.rs models/src/world/visibility.rs
    models/src/world/magicmap.rs models/src/creatures/conditions.rs
    models/src/creatures/abilities.rs models/src/meta/saveload.rs
    models/src/meta/leaderboard.rs models/src/mind/autofight.rs)
UPDATE=engine/src/update.rs
TARGETING=(auto_fight_turn ranged_auto_fight handle_targeting_input cycle_target reticle_targets
    spell_target_cursor aim_cursor_to announce_look meet_its_eyes aim_range fire_at_target
    begin_look things_at open_tile_info describe_target open_reticle open_reticle_for nearest_mob
    wasted_on begin_fire aim_returner begin_reach_attack aim_throw use_or_aim)

lock() {
    mkdir -p "$C"
    exec 9>"$C/lock"
    flock -n 9 && return
    echo "du.sh: another run is using $C, waiting for it to end" >&2
    flock 9
}

tool() {
    CARGO_TARGET_DIR=$C/tool nice cargo build -q --release --manifest-path "$D/tool/Cargo.toml"
}

copy() {
    mkdir -p "$T"
    tool
    rsync -a --delete --exclude /target --exclude /.git --exclude /.claude --exclude /du-paths "$R/" "$T/"
    for crate in models engine; do
        sed -i "s#^\[dependencies\]#[dependencies]\ndutrace = { path = \"$D/trace\" }#" "$T/$crate/Cargo.toml"
    done
}

# $1 is `instrument` or `bounds-instrument`, $2 its static model.
build() {
    local only
    only=$(IFS=+; echo "${TARGETING[*]}")
    "$TOOL" "$1" "$T" "$2" "${FILES[@]}" "$UPDATE@$only"
    cd "$T"
    CARGO_TARGET_DIR=$C/build nice cargo test -q --workspace --lib --bins --tests --no-run 2>&1 |
        { grep -A9 '^error' || true; }
}

sync() {
    copy
    build instrument "$C/static.tsv"
}

bounds() {
    T=$C/btree
    copy
    build bounds-instrument "$C/bounds.tsv"
    run "$C/btr"
    rebound "$@"
}

rebound() { "$TOOL" bounds-report "$C/bounds.tsv" "$C/btr" "$R" "$D/bounds.txt" "$@"; }

# The skipped test greps the sources, and instrumenting rewrites those.
run() {
    local out=${1:-$C/tr}
    rm -rf "$out"
    mkdir -p "$out"
    cd "$T"
    DUTRACE_OUT=$out CARGO_TARGET_DIR=$C/build nice cargo test --workspace --lib --bins --tests \
        --no-fail-fast -- --skip no_raw_name_read_arrives_unreviewed >"$C/run.log" 2>&1 || true
    grep -E '^error|^test result|^test .*FAILED|panicked at' "$C/run.log"
}

rep() { "$TOOL" report "$C/static.tsv" "$C/tr" "$D/rules.txt" "$@"; }

dump() {
    for f in "$@"; do awk -F'\t' -v f="$f" '
function names(s,  a,n,i,o){n=split(s,a,",");for(i=1;i<=n;i++)if(a[i]!="")o=o (o==""?"":",") V[a[i]+1];return o}
$1=="F"{on=($4==f); if(on){split($5,V,","); print "## " $4 " " $3}}
$1=="N"&&on{printf "%s@%s%s",$3,$4,$5; u=names($6); d=names($7)
    if(u!="")printf " u:%s",u; if(d!="")printf " d:%s",d; print " ->" $8}' "$C/static.tsv"; done
}

case ${1:-} in
sync | run) lock; "$1" ;;
rep | dump | bounds | rebound) lock; "$@" ;;
check) lock; shift; sync; run; rep -v "$@" ;;
pin) lock; "$TOOL" pin "$C/static.tsv" "$D/rules.txt" ;;
pin-bounds) lock; "$TOOL" bounds-pin "$C/bounds.tsv" "$R" "$D/bounds.txt" ;;
*) sed -n '2,17s/^# \{0,1\}//p' "$0"; exit 2 ;;
esac
