#!/usr/bin/env bash
# proves the analysis of the checker, then breaks the analysis in many ways and requires that each
# proof notices. Prints what holds for each property, and fails when any part did not run
#
# usage: proofs/checker/prove.sh
set -euo pipefail
cd "$(dirname "$0")/../.."

threads=${PROVE_JOBS:-8}
# mutants run at the same time, with two threads each
lanes=$(((threads + 1) / 2))
verus_version=0.2026.12.20.7c69201
export RUSTUP_AUTO_INSTALL=0
# the errors of the prover are read below, and CI colors them
export CARGO_TERM_COLOR=never

if ! command -v verus > /dev/null || ! command -v cargo-verus > /dev/null; then
    echo "error: nothing was proven, because verus and cargo-verus are not installed" >&2
    echo "install release $verus_version from https://github.com/verus-lang/verus/releases" >&2
    exit 1
fi
found=$(cd / && verus --version | sed -n 's/^ *Version: //p')
if [[ "$found" != "$verus_version" ]]; then
    echo "error: nothing was proven, expected verus $verus_version, found ${found:-none}" >&2
    exit 1
fi

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
sources=(checker/src/lib.rs checker/src/graph.rs checker/src/policy.rs checker/src/report.rs
    checker/src/{quantities,work}.rs checker/src/graph/duty.rs checker/src/report/duties.rs checker/src/policy/watch.rs
    checker/src/{graph,graph/duty,policy,report,quantities}/proof.rs)

# everything that is believed instead of proven, so a new entry needs a decision here and in the docs
awk '
    match($0, /axiom fn [a-z_]+/) { print substr($0, RSTART, RLENGTH) }
    match($0, /(assume_specification|assume\(|admit\().*/) { print substr($0, RSTART, RLENGTH) }
    match($0, /(verifier::|verus_verify\()external(_body|_fn_specification|_type_specification)?[^_a-z]/) {
        kind = substr($0, RSTART, RLENGTH)
        gsub(/verifier::|verus_verify\(|[^_a-z]/, "", kind)
    }
    kind != "" && match($0, /fn [a-z_]+/) { print kind " " substr($0, RSTART, RLENGTH); kind = "" }
' "${sources[@]}" > "$work/trusted"
diff proofs/checker/trusted.txt "$work/trusted" || {
    echo "error: the list of assumptions changed, review proofs/checker/trusted.txt" >&2
    exit 1
}

# a defect that no longer fits the code tests nothing, and finding out takes no proof
patches=(proofs/checker/mutations/*.patch)
stale=0
for patch in "${patches[@]}"; do
    if ! patch --dry-run --quiet --force --fuzz=0 -p1 < "$patch" > /dev/null 2>&1; then
        echo "error: $patch does not apply" >&2
        stale=1
    fi
done
[[ "$stale" == 0 ]] || exit 1

# prints the summary line of the prover, which is missing when the code did not even compile
verify() { # package directory, target directory, threads, log
    # the breadth-first search invariant can exceed the default solver budget
    (cd "$1" && CARGO_TARGET_DIR=$2 cargo verus focus --locked -- --num-threads "$3" --rlimit 30) > "$4" 2>&1 || true
    sed -n 's/^verification results:: //p' "$4"
}

echo "proving the shipped sources"
target=$PWD/proofs/checker/target
summary=$(verify proofs/checker "$target" "$threads" "$work/proof.log")
if [[ ! "$summary" =~ ^[1-9][0-9]*\ verified,\ 0\ errors$ ]]; then
    cat "$work/proof.log" >&2
    echo "error: the proof failed: ${summary:-no result}" >&2
    exit 1
fi
echo "verus $verus_version: $summary"

echo "testing the assumption about orders, and comparing the analysis with a second implementation"
tests=(derived_orders_are_lawful generated_graphs_agree_with_the_reference
    duties::generated_owners_agree_with_the_reference)
cargo +stable test --manifest-path checker/Cargo.toml --locked --test graph_analysis -- \
    --exact "${tests[@]}" > "$work/tests.log" 2>&1 || { cat "$work/tests.log" >&2; exit 1; }
if ! grep -q "^test result: ok. ${#tests[@]} passed" "$work/tests.log"; then
    cat "$work/tests.log" >&2
    echo "error: not all of these tests ran: ${tests[*]}" >&2
    exit 1
fi

# names the function that each error of the prover is in, or whose promises it is about
failing_functions() { # package root, log
    local file line
    sed -n '/^error/,/-->/s/^ *--> .*\(checker\/src\/[^:]*\):\([0-9]*\):.*/\1 \2/p' "$2" |
        while read -r file line; do
            awk -v line="$line" '
                # an item ends at the closing brace that is indented like its first line
                name != "" && $0 == indent "}" { if (NR >= line) exit; name = "" }
                match($0, /^ *(pub(\([a-z]+\))? )?(const )?fn [a-z_]+/) {
                    name = substr($0, RSTART, RLENGTH)
                    indent = name
                    sub(/[^ ].*/, "", indent)
                    sub(/.*fn /, "", name)
                }
                NR >= line && name != "" { print name; exit }
            ' "$1/$file"
        done
}

# each mutant is one deliberate defect in the real code. The first lines of a patch say which
# property it breaks and in which function the proof has to fail
mutant() { # patch, lane
    local patch=$1 name dir lane="$work/lane$2" summary property function
    name=$(basename "$patch" .patch)
    property=$(sed -n 's/^property: //p' "$patch")
    function=$(sed -n 's/^fails in: //p' "$patch")
    dir="$lane/$name"
    mkdir -p "$dir/checker" "$dir/proofs/checker"
    cp -r checker/src checker/toolchain-pin.json "$dir/checker/"
    cp proofs/checker/Cargo.{toml,lock} "$dir/proofs/checker/"
    if ! patch --quiet --fuzz=0 --directory "$dir" -p1 < "$patch" > "$dir/log" 2>&1; then
        echo "$property|$name|error: the patch does not apply" >> "$work/mutants"
        return
    fi
    summary=$(verify "$dir/proofs/checker" "$lane/target" 2 "$dir/log")
    if [[ -z "$property" || -z "$function" ]]; then
        echo "$property|$name|error: the patch names no property or function" >> "$work/mutants"
    elif [[ ! "$summary" =~ ,\ [1-9][0-9]*\ errors?$ ]]; then
        echo "$property|$name|error: not noticed (${summary:-no result, see $name.log})" >> "$work/mutants"
        cp "$dir/log" "proofs/checker/target/$name.log"
    elif ! grep -qx "$function" <<< "$(failing_functions "$dir" "$dir/log")"; then
        echo "$property|$name|error: noticed, but not in $function" >> "$work/mutants"
        cp "$dir/log" "proofs/checker/target/$name.log"
    else
        echo "$property|$name|noticed" >> "$work/mutants"
    fi
}

echo "breaking the analysis in ${#patches[@]} ways"
for ((lane = 0; lane < lanes; lane++)); do
    (
        mkdir -p "$work/lane$lane"
        # the dependencies are compiled already, and two builds cannot share one directory
        cp -r "$target" "$work/lane$lane/target"
        for ((i = lane; i < ${#patches[@]}; i += lanes)); do
            mutant "${patches[i]}" "$lane"
        done
    ) &
done
wait

failed=0
if grep 'error:' "$work/mutants" >&2 || [[ $(wc -l < "$work/mutants") != "${#patches[@]}" ]]; then
    failed=1
fi

echo
echo "| Property | Kind of result | Size | Mutants noticed |"
echo "|---|---|---|---|"
while IFS='|' read -r property kind size; do
    all=$(grep -c "^$property|" "$work/mutants" || true)
    noticed=$(grep -c "^$property|.*|noticed$" "$work/mutants" || true)
    echo "| $property | $kind | $size | $noticed of $all |"
    if [[ "$all" == 0 || "$all" != "$noticed" ]]; then
        failed=1
    fi
done < proofs/checker/properties.txt
echo
echo "tool: verus $verus_version on the shipped source files, no model"
echo "assumed: $(paste -sd ';' proofs/checker/trusted.txt | sed 's/;/; /g')"

if [[ "$failed" != 0 ]]; then
    echo "error: at least one property was skipped or its proof does not notice a defect" >&2
    exit 1
fi
