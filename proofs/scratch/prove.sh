#!/usr/bin/env bash
# runs every proof of `Scratch` and reports what each one shows, see docs/verification.md
# usage: proofs/scratch/prove.sh all|code|model|mutations
set -euo pipefail
cd "$(dirname "$0")/../.."

kani_version=0.68.0
jobs=${PROVE_JOBS:-8}
# a query takes seconds, a few take two minutes, and a longer one means that a harness has to be split
timeout=${PROVE_TIMEOUT:-480}
table=proofs/scratch/properties.json
# the allocator does not depend on the other features of the library
features=(--no-default-features --features scratch)
kani=(cargo kani "${features[@]}" -Z stubbing -Z unstable-options --harness-timeout "${timeout}s" --output-format terse)

# the status of the replay when the code and the model differ, see Replay.lean
differs=3

# proven, refuted by a failed check, or undecided, for each harness in the JSON of Kani
#
# every case of a proof has to happen. Those of a claim are checked by the claim `Reached` next to it
verdicts='.verification_results.results[]
    | (.harness_id | sub("^scratch::proofs::"; "")) as $name
    | ($name | test("::.*::") and (endswith("::Reached") | not)) as $covered
    | [.checks[] | select(.category == "cover" and ($covered | not))] as $cases
    | [.checks[] | select(.status == "Failure" and .category != "unwind")] as $broken
    | [$name,
       (if .status == "Success" and any($cases[]; .status != "Satisfied") then "vacuous"
        elif .status == "Success" then "proven"
        elif $broken != [] then "refuted"
        else "undecided" end)]
    | @tsv'

fail() {
    echo "error: $*" >&2
    exit 1
}

out=$(mktemp -d)
trap 'rm -rf "$out"' EXIT

need_kani() {
    local found
    found=$(cargo kani --version 2>/dev/null | grep -oE '[0-9]+\.[0-9]+\.[0-9]+' | head -n 1) || true
    [[ "$found" == "$kani_version" ]] || fail "cannot run the proofs of the code, they need Kani $kani_version and found ${found:-none}." \
        "Run \`cargo install --locked kani-verifier --version $kani_version && cargo kani setup\`"
}

need_lean() {
    lean_version=$(cd proofs/scratch/lean && lake env lean --version 2>/dev/null | grep -oE 'version [0-9.]+' | cut -d ' ' -f 2) || true
    [[ -n "$lean_version" ]] || fail "cannot run the proofs of the model, they need Lean. Install elan from https://elan.lean-lang.org, it reads proofs/scratch/lean/lean-toolchain"
}

# every harness has to be found, named by a property, and proven with all its cases reachable
code() {
    need_kani
    cargo kani "${features[@]}" list -Z stubbing --format json > "$out/list.log" 2>&1 || { cat "$out/list.log" >&2; exit 1; }
    jq -er '."standard-harnesses" | to_entries[] | .value[]' kani-list.json | sed 's/^scratch::proofs:://' | sort > "$out/harnesses"
    rm -f kani-list.json
    [[ -s "$out/harnesses" ]] || fail "Kani found no harness"

    local status=0
    "${kani[@]}" -j "$jobs" --export-json "$out/kani.json" > "$out/kani.log" 2>&1 || status=$?
    [[ -s "$out/kani.json" ]] || { tail -n 40 "$out/kani.log" >&2; fail "Kani did not run"; }
    jq -r "$verdicts" "$out/kani.json" | sort > "$out/verdicts"
    if ! diff "$out/harnesses" <(cut -f 1 "$out/verdicts") >&2; then
        fail "not every proof ran"
    fi
    if grep -v $'\tproven$' "$out/verdicts" >&2; then
        fail "these proofs did not succeed, repeat one with \`cargo kani -Z stubbing --harness <name>\`"
    fi
    [[ "$status" == 0 ]] || fail "Kani failed with status $status"
    jq -r '.properties[].kani[]' "$table" > "$out/prefixes"
    while read -r harness; do
        # shellcheck disable=SC2016
        awk -v name="$harness" 'index(name, $0) == 1 { found = 1 } END { exit !found }' "$out/prefixes" \
            || fail "no property in $table names the proof $harness"
    done < "$out/harnesses"
    while read -r prefix; do
        grep -q "^$prefix" "$out/harnesses" || fail "$table names $prefix, which no proof has"
    done < "$out/prefixes"
}

# build the proofs, reject any axiom that Lean does not have itself, and replay the real allocator
model() {
    need_lean
    (cd proofs/scratch/lean && lake build --wfail) > "$out/lean.log" 2>&1 || { cat "$out/lean.log" >&2; fail "the model has no proof"; }
    jq -r '.properties[].lean[]' "$table" | sort -u > "$out/theorems"
    { echo "import Scratch"; sed 's/^/#print axioms Scope./' "$out/theorems"; } > "$out/axioms.lean"
    (cd proofs/scratch/lean && lake env lean "$out/axioms.lean") > "$out/axioms"
    if grep -vE "^'[^']*' (does not depend on any axioms|depends on axioms: \[(propext|Quot\.sound|Classical\.choice|, )*\])\$" "$out/axioms" >&2; then
        fail "a theorem depends on more than the axioms of Lean"
    fi
    [[ $(wc -l < "$out/axioms") == $(wc -l < "$out/theorems") ]] || fail "not every theorem was checked"
    local status=0
    record "$PWD" "$out/trace" 2> "$out/record.log" || { cat "$out/record.log" >&2; fail "no steps were recorded, so nothing was compared"; }
    replay "$out/trace" > "$out/replay" || status=$?
    case "$status" in
        0) ;;
        "$differs") fail "the code and the model differ" ;;
        *) fail "the replay did not finish" ;;
    esac
}

# write the steps of the allocator in a source tree to a file
record() { # source tree, trace
    (cd "$1" && SCRATCH_TRACE=$2 cargo +stable test --quiet --locked "${features[@]}" --test scratch_trace -- --ignored) >&2 || return 1
    # the last line shows that the recorder reached its end
    [[ "$(tail -n 1 "$2")" == end ]] || { echo "the recorder wrote no complete trace" >&2; return 1; }
}

# repeat a trace in the model, with the status $differs when the two disagree
replay() { # trace
    proofs/scratch/lean/.lake/build/bin/replay "$1"
}

# print what the parts that ran have shown, for each property
report() {
    echo "features: ${features[*]}"
    touch "$out/harnesses" "$out/theorems"
    jq -r --rawfile harnesses "$out/harnesses" --rawfile theorems "$out/theorems" \
        --arg kani "$kani_version" --arg lean "${lean_version:-}" '
        ($harnesses | split("\n") | map(select(. != ""))) as $harnesses
        | ($theorems | split("\n") | map(select(. != ""))) as $theorems
        | .properties[]
        | (.kani as $prefixes
            | [$harnesses[] | select(. as $name | any($prefixes[]; . as $p | $name | startswith($p)))] | length) as $count
        | select($count > 0 or (.lean != [] and $theorems != []))
        | "\(.name)",
          (if $count > 0 then
              "  code:    proven for any earlier operations, \($count) proofs with Kani \($kani)",
              "  bounds:  \(.bounds)"
           else empty end),
          (if .lean != [] and $theorems != [] then
              "  model:   proven without bounds, Lean \($lean): \(.lean | join(", "))"
           else empty end),
          "  assumes: \(.assumes)"' "$table"
    [[ ! -s "$out/harnesses" ]] || echo "code: $(wc -l < "$out/harnesses") proofs"
    [[ ! -s "$out/theorems" ]] || echo "model: $(wc -l < "$out/theorems") theorems, $(cat "$out/replay")"
}

# break the real code in one way, and require that the named proof finds it
mutation() {
    local name=$1 tree=$out/$1 file breaks by="" status=0
    file=$(jq -er --arg name "$name" '.mutations[$name].file' "$table")
    breaks=$(jq -er --arg name "$name" '.mutations[$name].breaks' "$table")
    mkdir "$tree"
    cp -r Cargo.toml Cargo.lock README.md src bloodlust-macros examples tests "$tree"
    jq -jRs --slurpfile table "$table" --arg name "$name" '
        $table[0].mutations[$name] as $change
        | split($change.from)
        | if length == 2 then join($change.to) else error("the code of this mutation occurs \(length - 1) times") end
    ' "$file" > "$tree/$file" || { echo "$name: cannot be applied"; return 1; }

    (cd "$tree" && "${kani[@]}" --exact --harness "scratch::proofs::$breaks" --export-json result.json > kani.log 2>&1) || status=$?
    if [[ "$status" == 0 || ! -s "$tree/result.json" ]] || ! jq -r "$verdicts" "$tree/result.json" | grep -qxF "$breaks"$'\trefuted'; then
        tail -n 20 "$tree/kani.log"
        echo "$name: $breaks did not refute it"
        return 1
    fi
    if jq -e --arg name "$name" '.mutations[$name].replay' "$table" > /dev/null; then
        # a defect can end the recorder, but only a difference in the steps before that counts
        if ! record "$tree" "$tree/trace" 2> "$tree/record.log" && [[ ! -s "$tree/trace" ]]; then
            tail -n 20 "$tree/record.log"
            echo "$name: no steps were recorded, so the replay shows nothing"
            return 1
        fi
        status=0
        replay "$tree/trace" > "$tree/replay.log" 2>&1 || status=$?
        if [[ "$status" != "$differs" ]]; then
            tail -n 20 "$tree/replay.log"
            echo "$name: the replay reported no difference"
            return 1
        fi
        by=" and by the replay, $(tail -n 1 "$tree/replay.log")"
    fi
    rm -rf "$tree/target"
    echo "$name: found by $breaks$by"
}

mutations() {
    need_kani
    need_lean
    (cd proofs/scratch/lean && lake build replay) > "$out/lean.log" 2>&1 || { cat "$out/lean.log" >&2; exit 1; }
    jq -er '([.properties[].mutations[]] | unique) as $used
        | if any(.properties[]; .mutations == []) then error("a property has no mutation")
          elif $used != (.mutations | keys) then error("mutations and properties do not match")
          else $used[] end' "$table" > "$out/mutations"
    export -f mutation record replay
    export out table verdicts differs
    export KANI="${kani[*]}" FEATURES="${features[*]}"
    # shellcheck disable=SC2016
    xargs -P "$jobs" -I '{}' bash -euo pipefail -c 'read -ra kani <<< "$KANI"; read -ra features <<< "$FEATURES"; mutation "$1"' _ '{}' < "$out/mutations" \
        || fail "a proof does not notice a defect that it has to find"
    echo "$(wc -l < "$out/mutations") mutations, all found"
}

case "${1:-}" in
    code)
        code
        report
        ;;
    model)
        model
        report
        ;;
    mutations) mutations ;;
    all)
        need_kani
        need_lean
        code
        model
        report
        mutations
        ;;
    *) fail "usage: proofs/scratch/prove.sh all|code|model|mutations" ;;
esac
