#!/usr/bin/env bash
# Run all harnesses, then require counterexamples and unreachable covers on edited copies
set -euo pipefail
cd "$(dirname "$0")/../.."
root=$PWD
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cp Cargo.lock "$work/"
cd "$work"
export CARGO_TARGET_DIR="$work/target" CARGO_BUILD_BUILD_DIR="$work/target"
cat >Cargo.toml <<TOML
[package]
name = "conditions"
version = "0.0.0"
edition = "2024"
publish = false
[lib]
path = "lib.rs"
[dependencies]
bloodlust = { path = "$root", default-features = false, features = ["contract"] }
[lints.rust]
unexpected_cfgs = { level = "warn", check-cfg = ['cfg(kani)'] }
TOML

source_file="$root/proofs/conditions/lib.rs"
cp "$source_file" lib.rs
cargo +stable test --release --lib
prove() {
    CARGO_TERM_COLOR=never timeout "${PROVE_TIMEOUT:-300}" cargo kani --output-format terse "$@" >log 2>&1
}
prove || { cat log; exit 1; }
cat log
covers() {
    awk -v h="$1..." -v count="$2" '
        /^Checking harness / { active = $3 == h; if (active) seen++ }
        active && /cover properties satisfied/ { if ($2 != count || $4 != count) bad = 1; found++ }
        END { exit (bad || seen != 1 || found != 1) }' log
}
complete() {
    grep -Fxq "Complete - 4 successfully verified harnesses, 0 failures, 4 total." log &&
    covers payload 4 && covers slice 4 && covers method 4 && covers callers 3
}
complete || { echo "missing harness or boundary" >&2; exit 1; }
sed -i "/^Checking harness callers/d" log
if complete; then echo "missing caller harness went unnoticed" >&2; exit 1; fi

# Each broken neighbor must fail in the intended function for the stated reason
reject() {
    local name=$1 edit=$2 harness=$3 expected=$4 status=0
    sed "$edit" "$source_file" >lib.rs
    if cmp -s "$source_file" lib.rs; then echo "unchanged mutant: $name" >&2; exit 1; fi
    prove --harness "$harness" --exact || status=$?
    if [[ $status != 1 ]] || ! grep -Fq "Failed Checks: \"$expected" log ||
        ! grep -Fxq "Verification failed for - $harness" log; then
        cat log >&2
        echo "wrong failure for $name" >&2
        exit 1
    fi
    echo "rejected $name in $harness"
}
reject wrong-payload 's/^    7 + n/    8 + n/' payload "bloodlust: frame_end ensures"
reject wrong-slice 's/^    8 - xs/    9 - xs/' slice "bloodlust: remaining ensures"
reject wrong-method 's/n += 1;/n += 0;/' method "bloodlust: advance ensures"
reject narrow-payload 's/requires(n <= 4096)/requires(n < 4096)/' callers "payload requires"
reject narrow-slice 's/requires(xs.len() <= 8)/requires(xs.len() < 8)/' callers "slice requires"
reject narrow-method 's/requires(n <= 254)/requires(n < 254)/' callers "method requires"

# Kani can return success on an empty domain or when a cover was removed
incomplete() {
    local harness=$1 edit=$2 count=$3
    sed "$edit" "$source_file" >lib.rs
    prove --harness "$harness" --exact || { cat log >&2; exit 1; }
    if covers "$harness" 4 || ! awk -v h="$harness..." -v count="$count" '
        /^Checking harness / { active = $3 == h }
        active && /cover properties satisfied/ && $2 == count { found = 1 }
        END { exit !found }' log; then
        cat log >&2
        exit 1
    fi
    echo "rejected $harness with $count covers reached"
}
incomplete payload 's/requires(n <= 4096)/requires(n > 4096 \&\& n <= 4096)/' 0
incomplete slice 's/requires(xs.len() <= 8)/requires(xs.len() > 8 \&\& xs.len() <= 8)/' 0
incomplete method 's/requires(n <= 254)/requires(n > 254 \&\& n <= 254)/' 0
for harness in payload slice method; do
    incomplete "$harness" '/kani::cover!(true, "return");/d' 3
done
