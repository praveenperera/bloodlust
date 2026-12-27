#!/usr/bin/env bash
# Run from the repository root. Mutations never touch the checkout
set -euo pipefail
export CARGO_TERM_COLOR=never
root=$PWD
temp=$(mktemp -d)
trap 'rm -rf "$temp"' EXIT
mkdir -p "$temp"/{checker,fixtures/frame-demo}
cp -R checker/{src,tests,Cargo.toml,Cargo.lock,toolchain-pin.json} "$temp/checker"
cp fixtures/frame-demo/expect.json "$temp/fixtures/frame-demo"
cd "$temp/checker"

paths() { cargo +stable test --locked --test bounds search::; }
graphs() { cargo +stable test --locked --lib bounds::tests::all_four_node_graphs; }
replay() { cargo +stable test --locked --lib bounds::tests::lean_certificates -- --ignored --nocapture; }
prove() { kani tests/bounds/kani.rs "$@"; }

echo 'Kani proof of production count arithmetic and component decisions, arbitrary u64 inputs, opaque evidence'
prove --output-format terse | tee "$temp/kani"
grep -Fq '4 successfully verified harnesses, 0 failures, 4 total' "$temp/kani"
echo 'Lean model proof for all finite derivations and walks, assuming local certificates and accurate input'
lean --version
replay | tee "$temp/replay"
grep -Fq 'Lean replay passed' "$temp/replay"
echo "Exhaustive check of component membership and rank for all 65536 four-node graphs"
graphs | tee "$temp/graphs"
grep -Fq "1 passed; 0 failed" "$temp/graphs"
echo 'Explicit path search on small random programs'
paths | tee "$temp/paths"
grep -Fq '3 passed; 0 failed' "$temp/paths"

# a compiler error, a skipped check or a timeout is never a counterexample
mutant() {
    local name=$1 module=$2 edit=$3 evidence=$4
    shift 4
    local source=src/bounds/$module.rs
    if [[ $module == bounds ]]; then source=src/bounds.rs; fi
    sed "$edit" "$root/checker/$source" > "$source"
    if cmp -s "$root/checker/$source" "$source"; then
        echo "mutation did not apply for $name" >&2
        exit 1
    fi
    if "$@" > "$temp/log" 2>&1 || ! grep -Fq "$evidence" "$temp/log"; then
        cat "$temp/log" >&2
        echo "no counterexample for $name" >&2
        exit 1
    fi
    echo "detected $name"
    grep -m1 -E 'graph [0-9]+,|case [0-9]+,|VERIFICATION:- FAILED|uncaught exception' "$temp/log" | cut -c1-108
    cp "$root/checker/$source" "$source"
}

failure='test search::random_paths ... FAILED'
mutant 'drop local events' count 's/cost.add(Bound::Finite(1))/cost.add(Bound::Finite(0))/' "$failure" paths
mutant 'lose the guard failure path' flow 's/else if let Some(guard)/else if false \&\& let Some(guard)/' "$failure" paths
mutant 'ignore success' flow 's/charged: true/charged: false/' "$failure" paths
mutant 'charge failed ticks' flow '/next: Some(local(\*failure)),/a\                    charged: true,' "$failure" paths
mutant 'use the normal exit for unwind' flow 's/Exit::Unwind.at(entry)/Exit::Return.at(entry)/' "$failure" paths
mutant 'assume every callee spends a step' flow 's/path.charged = !free\[call\]/path.charged = true/' "$failure" paths
mutant 'ignore normal return limits' count 's/flow.program.budgets\[id.index()\].map(|guard| guard.limit)/None/' "$failure" paths
mutant 'lose missing counts' count 's/return Bound::Unknown(reason)/return Bound::Finite(0)/' "$failure" paths
mutant 'wrap count addition' algebra 's/u64::checked_add/|a,b| Some(a.wrapping_add(b))/' "$failure" paths
mutant 'miss work on recursive descent' algebra 's/if context.positive()/if false/' 'test search::random_recursion ... FAILED' paths

mutant 'Kani arithmetic' algebra 's/u64::checked_add/|a,b| Some(a.wrapping_add(b))/' 'VERIFICATION:- FAILED' prove --output-format terse --harness arithmetic
mutant 'Kani unknowns' algebra 's/=> Self::Unknown(reason),/=> Self::Finite(0),/' 'VERIFICATION:- FAILED' prove --output-format terse --harness unknown_absorbs
mutant 'Kani nonlinear recursion' algebra 's/Internal::Two(link) => Some(link)/Internal::Two(_) => None/' 'VERIFICATION:- FAILED' prove --output-format terse --harness component_closure
mutant 'Lean bound replay' count 's/cost.add(Bound::Finite(1))/cost.add(Bound::Finite(0))/' 'bound failed' replay
mutant 'Lean unknown replay' steps 's/=> Self::Unknown(reason),/=> Self::Acyclic,/' 'unknown lost' replay
mutant 'Lean cycle replay' steps 's/if !path.charged {/if path.charged {/' 'cycle missed' replay
mutant 'reverse component order' scc 's/order.into_iter().rev()/order/' 'graph 2,' graphs
mutant 'take the higher normal charge' algebra 's/proven.min(limit)/proven.max(limit)/' "$failure" paths
mutant 'report prefixes on normal return' bounds 's/Returns::Possible(counts(Exit::Return.at(i)))/Returns::Possible(counts(Exit::Prefix.at(i)))/' "$failure" paths
mutant 'Kani guarded minimum' algebra 's/proven.min(limit)/proven.max(limit)/' 'VERIFICATION:- FAILED' prove --output-format terse --harness normal_charge
mutant 'assume every recursive guard reaches its limit' guarded 's/\&\& merged\[components.group\[edge.from\]\]/\&\& true/' 'test search::random_guarded_recursion ... FAILED' paths
