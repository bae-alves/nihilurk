#!/usr/bin/env bash
# du.sh: measures all-du-path and all-edge coverage of the clusters where defects gather.
#
#   du.sh sync              copy the working tree, instrument the cluster files, build the tests
#   du.sh run               run the tests and record every du-path they execute
#   du.sh rep [-v] [filter] report coverage; -v lists the missing paths
#   du.sh check [filter]    all three
#   du.sh dump fn...        print the graph of each function, with its node numbers
#   du.sh pin               stamp rules.txt with today's graphs, once its rules are reviewed
#
# Works on a copy under target/du-paths and never edits the checkout. Set DU_JOBS
# to build with more than two jobs.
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

tool() {
    CARGO_TARGET_DIR=$C/tool nice cargo build -q --release --manifest-path "$D/tool/Cargo.toml"
}

sync() {
    mkdir -p "$T"
    tool
    rsync -a --delete --exclude /target --exclude /.git --exclude /.claude --exclude /du-paths "$R/" "$T/"
    for crate in models engine; do
        sed -i "s#^\[dependencies\]#[dependencies]\ndutrace = { path = \"$D/trace\" }#" "$T/$crate/Cargo.toml"
    done
    local only
    only=$(IFS=+; echo "${TARGETING[*]}")
    "$TOOL" instrument "$T" "$C/static.tsv" "${FILES[@]}" "$UPDATE@$only"
    cd "$T"
    CARGO_TARGET_DIR=$C/build nice cargo test -q --workspace --lib --bins --tests --no-run 2>&1 |
        { grep -A9 '^error' || true; }
}

# The skipped test greps the sources, and instrumenting rewrites those.
run() {
    rm -rf "$C/tr"
    mkdir -p "$C/tr"
    cd "$T"
    DUTRACE_OUT=$C/tr CARGO_TARGET_DIR=$C/build nice cargo test --workspace --lib --bins --tests \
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
sync | run) "$1" ;;
rep | dump) "$@" ;;
check) shift; sync; run; rep -v "$@" ;;
pin) "$TOOL" pin "$C/static.tsv" "$D/rules.txt" ;;
*) sed -n '2,12s/^# \{0,1\}//p' "$0"; exit 2 ;;
esac
