# checks shared by local work and CI

stable := "stable"
library_min := "1.100.1"
pin_channel := `jq -er .channel checker/toolchain-pin.json`
pin_commit := `jq -er .commit checker/toolchain-pin.json`
miri_channel := "nightly-2026-08-21"
miri_commit := "8925ea358a0f265ca61026aadc7ecc506c545cbe"
steps_kani_version := "0.68.0"
steps_cbmc_version := "6.11.0"
bounds_lean_version := "4.37.1"

# the packages on crates.io, no other package may be publishable
published := "bloodlust-macros bloodlust bloodlust-checker"

# private rustup home of the checker toolchain, never ~/.rustup
pin_home := absolute_path(env("BLOODLUST_CHECKER_HOME", env("BLOODLUST_PIN_HOME", "_scratch/rustup-pin")))
pin_env := "env RUSTUP_HOME=" + quote(pin_home) + " BLOODLUST_PIN_HOME=" + quote(pin_home)
pinned := pin_env + " cargo +" + pin_channel
driver_cargo := "RUSTC_BOOTSTRAP=bloodlust_driver " + pinned

# a missing toolchain is an error, rustup must not answer with another one or install it
export RUSTUP_AUTO_INSTALL := "0"

# recipes run in parallel, and executing a file that was just written can then fail with "Text file busy".
# `[script]` lets bash read the file instead, so no recipe may start with `#!`
set script-interpreter := ["bash", "-euo", "pipefail"]

default:
    @just --list

# format every workspace
fmt: (_fmt "")

# check formatting without writing
fmt-check: (_fmt "--check")

_fmt mode:
    cargo +{{ stable }} fmt --all -- {{ mode }}
    rustfmt +{{ stable }} --edition 2024 {{ mode }} src/steps/proofs.rs tests/ui/steps.rs proofs/conditions/lib.rs
    cargo +{{ stable }} fmt --all --manifest-path fixtures/Cargo.toml -- {{ mode }}
    @just _fmt-checker {{ mode }}
    @if [ -f measure/Cargo.toml ]; then set -x; cargo +{{ stable }} fmt --all --manifest-path measure/Cargo.toml -- {{ mode }}; fi

# the checker uses its own compiler when that is installed, stable formats it the same way
[script]
_fmt-checker mode="":
    if [[ -d "{{ pin_home }}/toolchains" ]]; then
        just _pin-check
        set -x
        {{ pinned }} fmt --all --manifest-path checker/Cargo.toml -- {{ mode }}
    else
        echo "note: {{ pin_channel }} is not installed, formatting checker/ with {{ stable }}" >&2
        cargo +{{ stable }} fmt --all --manifest-path checker/Cargo.toml -- {{ mode }}
    fi

# lint every workspace with its own compiler, and each injected fault of the renderer by itself
[parallel]
clippy: _clippy-root _clippy-fixtures _clippy-checker _clippy-measure

_clippy-root: _stable-check
    cargo +{{ stable }} clippy --workspace --all-targets --locked -- -D warnings

_clippy-fixtures: _stable-check
    cargo +{{ stable }} clippy --manifest-path fixtures/Cargo.toml --workspace --all-targets --locked -- -D warnings
    cargo +{{ stable }} clippy --manifest-path fixtures/Cargo.toml -p frame-renderer --features inject-fs --all-targets --locked -- -D warnings
    cargo +{{ stable }} clippy --manifest-path fixtures/Cargo.toml -p frame-renderer --features inject-clock --all-targets --locked -- -D warnings
    cargo +{{ stable }} clippy --manifest-path fixtures/Cargo.toml -p frame-renderer --features inject-alloc --all-targets --locked -- -D warnings

# without the driver, the command also has to build on stable
_clippy-checker: _stable-check _pin-check
    cargo +{{ stable }} clippy --manifest-path checker/Cargo.toml --all-targets --locked -- -D warnings
    {{ driver_cargo }} clippy --manifest-path checker/Cargo.toml --all-features --all-targets --locked -- -D warnings

_clippy-measure: _stable-check
    @if [ -f measure/Cargo.toml ]; then set -x; cargo +{{ stable }} clippy --manifest-path measure/Cargo.toml --all-targets --locked -- -D warnings; fi

# compile the library and its macro at their minimum supported Rust version
check:
    {{ pin_env }} cargo +{{ library_min }} check --workspace --all-features --locked

# install the minimum compiler separately from the checker
check-install:
    RUSTUP_HOME={{ quote(pin_home) }} rustup toolchain install {{ library_min }} --profile minimal --no-self-update

# build and test the public crates, examples, documentation and consumers on stable only
[parallel]
stable: _stable-dev _stable-release _stable-consumers _stable-graph _licenses-check _ci-check

_stable-dev: _stable-check && _docs-check
    cargo +{{ stable }} test --workspace --locked
    cargo +{{ stable }} run --locked --example scoped_encoder
    cargo +{{ stable }} run --locked --example obligations
    cargo +{{ stable }} run --locked --example frame_budget
    cargo +{{ stable }} run --locked --example system_allocator
    cargo +{{ stable }} run --locked --example scratch_intersection
    cargo +{{ stable }} run --locked --example steps
    RUSTDOCFLAGS="-D warnings" cargo +{{ stable }} doc --workspace --no-deps --locked

_stable-release: _stable-check
    cargo +{{ stable }} test --workspace --release --locked

_stable-consumers: _stable-check
    cargo +{{ stable }} build --manifest-path fixtures/Cargo.toml --workspace --locked

# lint, test and document the library with every selection of features that `stable` leaves out
[parallel]
features: _features-selected _features-docs

# each feature alone, none, and the pairs that work together
feature_sets := "none contract budget linear scratch steps contract,budget budget,scratch steps,scratch"

[script]
_features-selected: _stable-check _features-manifest
    for set in {{ feature_sets }}; do
        selection=(--no-default-features --features "${set/#none/}" --locked)
        echo "features: $set"
        cargo +{{ stable }} clippy "${selection[@]}" --all-targets -- -D warnings
        cargo +{{ stable }} test --quiet "${selection[@]}"
    done

# the default has to be everything, and the macro crate must leave every decision to the library
[script]
_features-manifest: _stable-check
    cargo +{{ stable }} metadata --locked --no-deps --format-version 1 | jq -e '
        (.packages | map({key: .name, value: .features}) | from_entries) as $features
        | if ($features.bloodlust | (keys - ["default"]) != (.default | sort)) then
            error("the default features of bloodlust are not all of them")
          elif $features["bloodlust-macros"] != {} then
            error("bloodlust-macros has features, which could disagree with those of the library")
          else true end' > /dev/null
    for set in none budget,linear,scratch,steps; do
        tree=$(cargo +{{ stable }} tree --locked --no-default-features --features "${set/#none/}" --edges normal,build --prefix none)
        if [[ $(wc -l <<< "$tree") != 1 ]]; then
            echo "error: without \`contract\`, the features $set still build: $tree" >&2
            exit 1
        fi
    done

# build the documentation like docs.rs, and require that each item names its feature and none is left without one
[script]
_features-docs: _pin-check
    document() {
        RUSTC_BOOTSTRAP=bloodlust RUSTDOCFLAGS="-D warnings $1" {{ pinned }} doc -p bloodlust --no-deps --locked --target-dir target/docsrs "${@:2}"
    }
    pages=target/docsrs/doc/bloodlust
    rm -rf "$pages"
    document "--cfg docsrs" --all-features
    while read -r feature page; do
        if ! grep -q "Available on <strong>crate feature <code>$feature</code></strong> only" "$pages/$page"; then
            echo "error: $page does not say that it needs the feature $feature" >&2
            exit 1
        fi
    done <<'PAGES'
    contract attr.contract.html
    budget struct.Counting.html
    budget fn.check.html
    linear linear/index.html
    linear linear/struct.Duty.html
    scratch struct.Scratch.html
    steps struct.Steps.html
    steps struct.StepsExhausted.html
    PAGES

    rm -rf "$pages"
    document "-Z unstable-options --document-hidden-items" --no-default-features
    if items=$(find "$pages" -name '*.html' ! -name index.html ! -name all.html | grep .); then
        echo "error: without features, the library still has" $items >&2
        exit 1
    fi

# fail when `+stable` is another channel, or when nightly features are unlocked on it
[script]
_stable-check:
    if [[ -n "${RUSTC_BOOTSTRAP:-}" ]]; then
        echo "error: RUSTC_BOOTSTRAP unlocks nightly features, unset it" >&2
        exit 1
    fi
    release=$(rustc +{{ stable }} -vV | sed -n 's/^release: //p')
    if [[ ! "$release" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]; then
        echo "error: expected a stable compiler, found ${release:-none}" >&2
        exit 1
    fi

# keep compiler crates and checker dependencies out of what a user of the library builds
[script]
_stable-graph: _stable-check
    # a dependency is normal when its kind is null, on whatever platform
    names=$(cargo +{{ stable }} metadata --locked --all-features --format-version 1 | jq -er '
        (.packages | map({key: .id, value: .name}) | from_entries) as $names
        | (.resolve.nodes | map({key: .id, value: [
            .deps[] | select(any(.dep_kinds[]; .kind == null)) | .pkg
          ]}) | from_entries) as $normal
        | .packages[] | select(.name == "bloodlust" and .source == null) | .id
        | [recurse($normal[.][])] | unique | map($names[.]) | unique[]')
    grep -qx bloodlust-macros <<< "$names"
    if forbidden=$(grep -Ex 'rustc[-_].*|serde|serde_json|cargo_metadata|color-eyre|bloodlust-checker' <<< "$names"); then
        echo "error: the library depends on" $forbidden >&2
        exit 1
    fi
    echo "normal dependency graph of bloodlust:" $names

# write the licenses of all locked dependencies into the documentation
[script]
licenses:
    table=$(mktemp)
    trap 'rm -f "$table"' EXIT
    just _licenses-table > "$table"
    sed -i -e '/^<!-- licenses:start -->$/,/^<!-- licenses:end -->$/{//!d}' \
        -e "/^<!-- licenses:start -->\$/r $table" docs/rules-and-limits.md

[script]
_licenses-check: _stable-check
    documented=$(sed -n '/^<!-- licenses:start -->$/,/^<!-- licenses:end -->$/{//!p}' docs/rules-and-limits.md)
    if ! diff <(echo "$documented") <(just _licenses-table); then
        echo "error: the dependency table is outdated, run \`just licenses\` and review the change" >&2
        exit 1
    fi

# read every lockfile through Cargo, so that each license is the one its package declares
[script]
_licenses-table:
    workspaces=(. checker fixtures)
    if [[ -f measure/Cargo.toml ]]; then
        workspaces+=(measure)
    fi
    for workspace in "${workspaces[@]}"; do
        metadata=$(cargo +{{ stable }} metadata --manifest-path "$workspace/Cargo.toml" --locked --all-features --format-version 1)
        locked=$(grep -c '^\[\[package\]\]$' "$workspace/Cargo.lock")
        jq -e --argjson locked "$locked" --arg workspace "${workspace/#./root}" --arg published "{{ published }}" '
            if (.packages | length) != $locked then
                error("\($workspace): \(.packages | length) packages instead of \($locked)")
            elif any(.packages[] | select(.source == null);
                if .name | IN($published | splits(" ")) then .publish != null or .license != "Apache-2.0"
                else .publish != [] or .license != null end) then
                error("\($workspace): only \($published) may be publishable, and they need the license Apache-2.0")
            else . end
            | (.packages | map(select(.source == null).id)) as $own
            | [.resolve.nodes[] | select(.id | IN($own[])) | .deps[].pkg] as $direct
            | .packages[] | select(.source != null)
            | {name, version, license, workspace: $workspace,
               use: (if .id | IN($direct[]) then "direct" else "transitive" end)}
        ' <<< "$metadata"
    done | jq -rs --args '
        $ARGS.positional as $workspaces
        | "| Crate | Version | License | \($workspaces | map("`\(.)`") | join(" | ")) |",
          "|---|---|---|\($workspaces | map("---|") | join(""))",
          (group_by([.name, .version])[]
            | (map({key: .workspace, value: .use}) | from_entries) as $use
            | .[0] as $crate
            | "| `\($crate.name)` | \($crate.version) | \($crate.license // error("\($crate.name) declares no license")) | \($workspaces | map($use[.] // "") | join(" | ")) |")
    ' "${workspaces[@]/#./root}"

# run the guide examples and check links and rule names on every page
[script]
_docs-check:
    artifacts=$(cargo +{{ stable }} build --lib --examples --locked --message-format=json)
    library() {
        jq -ers --arg name "$1" 'first(.[] | select(.reason == "compiler-artifact" and .target.name == $name
            and (.target.kind | index("lib"))) | .filenames[] | select(endswith(".rlib")))' <<< "$artifacts"
    }
    mapfile -t search < <(jq -r 'select(.reason == "compiler-artifact") | .filenames[]' <<< "$artifacts" \
        | xargs -d '\n' dirname | sort -u | sed 's/^/-Ldependency=/')
    runtime=$(library bloodlust)
    mimalloc=$(library mimalloc)
    for page in README.md docs/scratch-memory.md docs/steps.md docs/obligations.md; do
        output=$(CARGO_MANIFEST_DIR="$PWD" rustdoc +{{ stable }} --edition 2024 --test "$page" "${search[@]}" \
            --extern "bloodlust=$runtime" --extern "mimalloc=$mimalloc" 2>&1) || { echo "$output" >&2; exit 1; }
        echo "$output"
        if ! grep -Eq '^test result: ok\. [1-9][0-9]* passed' <<< "$output"; then
            echo "error: $page has no example that runs" >&2
            exit 1
        fi
    done

    failed=0
    just _links README.md CHANGELOG.md docs/*.md {bloodlust-macros,checker,fixtures}/README.md || failed=1

    services='clock|fs|net|stdio|env|process|alloc|task|tls|support|error|format|meter'
    if ! diff <(grep -hoE "\"($services)::[a-z0-9-]+\"" checker/src/driver/rules.rs checker/src/driver/rules/*.rs | tr -d '"' | sort -u) \
        <(grep -oE "\`($services)::[a-z0-9-]+\`" docs/rules-and-limits.md | tr -d '`' | sort -u); then
        echo "error: docs/rules-and-limits.md does not list exactly the rules of the checker" >&2
        failed=1
    fi
    exit "$failed"

# check the relative links and headings of the given pages
[script]
_links +pages:
    failed=0
    for page in {{ pages }}; do
        while read -r link; do
            path=${link%%#*}
            target=$(dirname "$page")/$path
            if [[ -z "$path" ]]; then
                target=$page
            fi
            if [[ ! -e "$target" && "$path" == *performance.md && ! -e measure/Cargo.toml ]]; then
                echo "note: $page links to $link, which is written together with measure/" >&2
            elif [[ ! -e "$target" ]]; then
                echo "error: $page links to $link, which does not exist" >&2
                failed=1
            elif [[ "$link" == *#* ]]; then
                headings=$(sed -n 's/^##* //p' "$target" | tr '[:upper:]' '[:lower:]' | sed 's/[^a-z0-9 _-]//g; s/ /-/g')
                if ! grep -qxF -- "${link#*#}" <<< "$headings"; then
                    echo "error: $page links to $link, which has no such heading" >&2
                    failed=1
                fi
            fi
        done < <(grep -oE '\]\([^)]+\)' "$page" | sed 's/^](//; s/)$//' | grep -vE '^https?://')
    done
    exit "$failed"

# install the checker toolchain into its private home, which nothing else does
pin-install:
    RUSTUP_HOME={{ quote(pin_home) }} rustup toolchain install {{ pin_channel }} --profile minimal --no-self-update --component "$(jq -er '.components | join(",")' checker/toolchain-pin.json)"
    @just _pin-check

# fail unless the pinned checker toolchain is installed in its private home
[script]
_pin-check:
    if [[ ! -d "{{ pin_home }}/toolchains" ]]; then
        echo "error: {{ pin_channel }} is not installed in {{ pin_home }}, run \`just pin-install\`" >&2
        exit 1
    fi
    commit=$({{ pin_env }} rustc "+{{ pin_channel }}" -vV | sed -n 's/^commit-hash: //p')
    if [[ "$commit" != "{{ pin_commit }}" ]]; then
        echo "error: expected compiler {{ pin_commit }}, found ${commit:-none}" >&2
        exit 1
    fi

# build and test the checker with its pinned toolchain, then judge every consumer that must pass
checker: _stable-check _pin-check && _checker-matrix _positive
    {{ driver_cargo }} build --manifest-path checker/Cargo.toml --all-features --locked

# run all tests, and require proof that the matrix of consumers ran completely
[script]
_checker-matrix:
    log=$(mktemp)
    trap 'rm -f "$log"' EXIT
    # the consumers resolve offline, and a new machine has not downloaded their crates
    for workspace in . checker fixtures; do
        {{ pinned }} fetch --manifest-path "$workspace/Cargo.toml" --locked
    done
    {{ driver_cargo }} test --manifest-path checker/Cargo.toml --all-features --locked -- --show-output | tee "$log"
    if ! grep -Eq '^total: expected ([1-9][0-9]*), ran \1$' "$log"; then
        echo "error: the matrix of consumers did not run completely" >&2
        exit 1
    fi

# check consumers through plain Cargo commands, with the checker attached to their workspace
[script]
automatic: _stable-check _pin-check
    for workspace in . checker fixtures; do
        {{ pinned }} fetch --manifest-path "$workspace/Cargo.toml" --locked
    done
    {{ driver_cargo }} build --manifest-path checker/Cargo.toml --all-features --locked
    out=$({{ pinned }} metadata --manifest-path checker/Cargo.toml --format-version 1 --no-deps | jq -er .target_directory)
    sysroot=$({{ pin_env }} rustc +{{ pin_channel }} --print sysroot)
    bash checker/tests/automatic.sh "$out/debug" "$sysroot"
    bash checker/tests/automatic-regressions.sh "$out/debug" "$sysroot"
    bash checker/tests/driver-start.sh "$out/debug" "$sysroot"

# unknowns of contracts that promise nothing about waits or variation, which still pass
fixed_storage_unknowns := '''[
    ["crate::boxed", "opaque-dependency", "variation"],
    ["crate::boxed", "unsupported-operation", "variation"],
    ["crate::consume", "unsupported-operation", "variation"],
    ["crate::grow", "opaque-dependency", "variation"],
    ["crate::grow", "unsupported-operation", "variation"],
    ["crate::named_like_the_heap", "opaque-dependency", "variation"],
    ["crate::named_like_the_heap", "unsupported-operation", "variation"],
    ["crate::through_handle", "unsupported-operation", "variation"],
    ["crate::through_reference", "opaque-dependency", "variation"],
    ["crate::through_reference", "unsupported-operation", "variation"],
    ["crate::try_append", "opaque-dependency", "variation"],
    ["crate::try_append", "unsupported-operation", "variation"]
]'''
cache_key_unknowns := '''[
    ["crate::batch_keys", "opaque-dependency", "variation"],
    ["crate::batch_keys", "unsupported-operation", "variation"],
    ["crate::cache_key", "opaque-dependency", "variation"]
]'''
clean_unknowns := '''[
    ["crate::rotate_sum", "inline-assembly", "variation"],
    ["crate::rotate_sum", "inline-assembly", "waiting"],
    ["crate::rotate_sum", "opaque-dependency", "variation"]
]'''

[parallel]
_positive: (_judge "frame-demo" "--bin frame-demo" "frame-demo") (_judge "system-demo" "--bin system-demo" "system-demo") (_judge "frame-renderer" "--bin frame-renderer" "frame-renderer") (_judge "bounded-transform" "--lib" "bounded-transform") (_judge "scratch-memory" "--lib" "scratch-memory") (_judge "fixed-storage" "--lib" "fixed-storage" fixed_storage_unknowns) (_judge "cache-key" "--lib" "cache-key" cache_key_unknowns) (_judge "matrix-clean" "--lib" "static-matrix/clean" clean_unknowns)

# require a pass with exactly the reviewed contracts and exactly the expected unknowns, each as
# contract, reason and dimension
[script]
_judge package target directory unknowns="[]":
    output=$(cargo +{{ stable }} metadata --manifest-path checker/Cargo.toml --no-deps --format-version 1 | jq -er .target_directory)
    report=$(mktemp)
    trap 'rm -f "$report"' EXIT
    BLOODLUST_PIN_HOME={{ quote(pin_home) }} "$output/debug/cargo-bloodlust" check \
        --manifest-path fixtures/Cargo.toml -p {{ package }} {{ target }} --release \
        --expect fixtures/{{ directory }}/expect.json --json "$report"
    jq -er --slurpfile expected fixtures/{{ directory }}/expect.json --argjson allowed {{ quote(unknowns) }} '
        ([.report.roots[].path] | sort) as $found
        | ($expected[0].roots | map(.path) | sort) as $reviewed
        | ([.report.roots[] | .path as $path | .inferred.unknowns[] | [$path, .reason, .dimension]] | sort) as $unknowns
        | (if $allowed == [] then "0 unknown" else "\($allowed | length) expected unknown" end) as $summary
        | if .result == "complete" and .report.verdict == "pass" and $found == $reviewed and $unknowns == ($allowed | sort) then
            "{{ package }}: \($found | length) reviewed contracts, 0 unexpected, \($summary)"
          else error("{{ package }}: unexpected report") end' "$report"

# build, test and run the independent consumers on stable, with and without injected faults
[parallel]
downstream: (_downstream "dev") (_downstream "release")

[script]
_downstream profile: _stable-check
    consumer() {
        cargo +{{ stable }} "$1" --manifest-path fixtures/Cargo.toml --profile {{ profile }} --locked "${@:2}"
    }
    expect() {
        local expected=$1 actual
        actual=$(consumer run --quiet "${@:2}")
        if [[ "$actual" != "$expected" ]]; then
            echo "error: {{ profile }} run of ${*:2} printed: $actual" >&2
            exit 1
        fi
        echo "{{ profile }} run of ${*:2}: ok"
    }

    # the tests also start the programs that a budget has to stop
    consumer test --workspace
    for fault in inject-fs inject-clock inject-alloc; do
        consumer test -p frame-renderer --features "$fault"
    done

    output=$(mktemp -d)
    trap 'rm -rf "$output"' EXIT
    frames='0 [85, 85, 0, 255, 15, 15, 0, 255, 240, 240, 0, 255, 1, 1, 0, 255]
    2 [87, 85, 2, 255, 13, 15, 2, 255, 242, 240, 2, 255, 3, 1, 2, 255]
    255 [170, 85, 255, 255, 240, 15, 255, 255, 15, 240, 255, 255, 254, 1, 255, 255]'
    expect "" -p frame-demo
    expect "counted 1 request of 48 bytes through the system allocator" -p system-demo
    expect "$frames" -p frame-renderer
    for fault in inject-fs inject-clock inject-alloc; do
        expect "$frames" -p frame-renderer --features "$fault"
    done
    expect "copied 16 bytes" -p bounded-transform
    expect "2 matches, 0 requests, 0 bytes" -p scratch-memory
    expect "3 keys and 1 refused in 2 batches, 0 heap requests, 400 of 768 bytes" -p cache-key
    expect "[3, 3, 8, 9, 10, 11, 12, 1]" -p fixed-storage
    expect "appended 0 bytes" -p conditional-growth
    expect "5 bytes" -p stable-only-violation -- fixtures/stable-only-violation/tests/five-bytes.txt
    expect "exported 2 records" -p exporter -- "$output/records" one two
    [[ "$(ls "$output")" == records ]]

# check the meter, scratch, steps, obligations and a consumer of scratch with Miri, including its default leak checks
miri: _miri-check
    MIRIFLAGS="" cargo +{{ miri_channel }} miri test --test meter_miri --test linear_duty --test scratch --test steps --test steps_scratch --locked
    MIRIFLAGS="" cargo +{{ miri_channel }} miri test --manifest-path fixtures/Cargo.toml -p cache-key --test memory --locked

[script]
_miri-check:
    commit=$(rustc "+{{ miri_channel }}" -vV | sed -n 's/^commit-hash: //p')
    if [[ "$commit" != "{{ miri_commit }}" ]]; then
        echo "error: expected {{ miri_channel }} at {{ miri_commit }}, found ${commit:-none}" >&2
        exit 1
    fi
    cargo "+{{ miri_channel }}" miri --version

[script]
_kani-check:
    command -v kani >/dev/null || { echo "error: install Kani {{ steps_kani_version }} and run cargo kani setup" >&2; exit 1; }
    versions=$(kani --version 2>&1)
    if ! grep -Fxq 'Kani Rust Verifier {{ steps_kani_version }} (standalone)' <<< "$versions" ||
        ! grep -Fxq 'CBMC {{ steps_cbmc_version }}' <<< "$versions"; then
        echo "error: expected Kani {{ steps_kani_version }} with CBMC {{ steps_cbmc_version }}, found $versions" >&2
        exit 1
    fi

# check the bound engine with Kani, Lean, exhaustive graphs and fault injection
[script]
prove-bounds: _kani-check
    command -v lean >/dev/null || { echo "error: install Lean {{ bounds_lean_version }} to check bounds" >&2; exit 1; }
    version=$(lean --version 2>&1) || { echo "error: Lean is unavailable: $version" >&2; exit 1; }
    if [[ "$version" != "Lean (version {{ bounds_lean_version }},"* ]]; then
        echo "error: expected Lean {{ bounds_lean_version }}, found $version" >&2
        exit 1
    fi
    bash checker/tests/bounds/verify.sh

# prove guarded functions and reject wrong results, narrow domains and missing coverage
[script]
prove-conditions: _kani-check
    bash proofs/conditions/prove.sh

# prove all step transitions and require a counterexample for each injected fault
[script]
prove-steps: _kani-check
    echo "Steps: one transition from any valid u64 balance, including every loan size and spend"
    echo "Assumes Rust's borrowing and drop rules. Unwinding is tested separately with Miri."
    tmp=$(mktemp -d)
    trap 'rm -rf "$tmp"' EXIT
    mkdir "$tmp/steps"
    cp src/steps/proofs.rs "$tmp/steps/"
    cp src/steps.rs "$tmp/"
    prove() {
        kani "$tmp/steps/proofs.rs" --output-format terse "$@"
    }
    prove | tee "$tmp/log"
    for name in steps_new steps_tick steps_batch steps_loan; do
        grep -Fxq "Checking harness $name..." "$tmp/log"
    done
    grep -Fxq 'Complete - 4 successfully verified harnesses, 0 failures, 4 total.' "$tmp/log"
    awk '/cover properties satisfied/ { if ($2 != $4) exit 1; n += $2 }
         END { if (n != 9) exit 1 }' "$tmp/log"

    # a compiler error or a different failed check does not count
    reject() {
        local name=$1 change=$2 check=$3
        sed "$change" src/steps.rs > "$tmp/steps.rs"
        if cmp -s src/steps.rs "$tmp/steps.rs"; then
            echo "error: mutation for $name did not change the source: $change" >&2
            exit 1
        fi
        if prove --harness "$name" --exact > "$tmp/log" 2>&1 ||
            ! grep -Fxq "Verification failed for - $name" "$tmp/log" ||
            ! grep -F 'Failed Checks:' "$tmp/log" | grep -Fq "$check"; then
            cat "$tmp/log" >&2
            echo "error: expected $name to reject $change for $check" >&2
            exit 1
        fi
        echo "$name rejected $change ($check)"
    }
    reject steps_new 's/remaining: limit,/remaining: 0,/' 'exact charge'
    reject steps_new 's/^        self.remaining$/        0/' 'conservation'
    reject steps_tick 's/self.tick_n(1)/self.tick_n(0)/' 'single tick outcome'
    reject steps_batch 's/ok_or(StepsExhausted)/ok_or_else(|| { self.remaining = 0; StepsExhausted })/' 'exact charge'
    reject steps_batch 's/self.remaining = self.remaining.checked_sub(amount).ok_or(StepsExhausted)?;/self.remaining -= amount;/' 'overflow'
    reject steps_loan 's/cap.min(self.remaining)/cap/' 'loan capped by parent and request'
    reject steps_loan 's/self.part.used()/self.part.limit/' 'exact charge'

# run every proof, which is no part of `accept` because few people have the tools
prove: prove-checker prove-scratch prove-steps prove-bounds prove-conditions

# prove the scratch allocator with Kani and Lean, or only one part: code, model or mutations
prove-scratch part="all": _stable-check
    proofs/scratch/prove.sh {{ part }}

# prove the analysis of the checker with Verus
prove-checker: _stable-check
    proofs/checker/prove.sh "${PROVE_JOBS:-4}"

# measure overhead on a quiet, fixed host, which is never part of CI
[script]
measure: _stable-check
    if [[ ! -f measure/Cargo.toml ]]; then
        echo "error: measure/Cargo.toml does not exist, so there is nothing to measure" >&2
        exit 1
    fi
    cargo +{{ stable }} run --manifest-path measure/Cargo.toml --release --locked -- --out _scratch/measure-out

# package every published crate, then install and use the packages the way a reader of the README does
[script]
package: _stable-check _pin-check
    root=$PWD
    out=$(mktemp -d)
    trap 'rm -rf "$out"' EXIT
    # local work can be uncommitted, a release is always packaged from its tag
    cargo +{{ stable }} package --workspace --locked --allow-dirty --target-dir "$out/target"
    cargo +{{ stable }} package --manifest-path checker/Cargo.toml --locked --allow-dirty --target-dir "$out/target"
    for name in {{ published }}; do
        mkdir "$out/$name"
        tar -xzf "$out/target/package/$name"-[0-9]*.crate --strip-components 1 -C "$out/$name"
        cmp LICENSE "$out/$name/LICENSE"
        [[ -s "$out/$name/README.md" ]]
    done

    # the first two examples of the README, with the versions that this repository has locked
    mkdir -p "$out/consumer/src/bin"
    cd "$out/consumer"
    example() {
        awk -v wanted="$1" '/^```rust$/ { inside = ++count == wanted; next } /^```$/ { inside = 0 } inside' "$root/README.md"
    }
    example 1 > src/main.rs
    example 2 > src/bin/guarded.rs
    cp "$root/Cargo.lock" .
    printf '%s\n' '[package]' 'name = "consumer"' 'edition = "2024"' '[dependencies]' \
        'bloodlust = "*"' 'mimalloc = "0.1"' '[patch.crates-io]' \
        "bloodlust = { path = \"$out/bloodlust\" }" \
        "bloodlust-macros = { path = \"$out/bloodlust-macros\" }" > Cargo.toml
    cargo +{{ stable }} run --bin consumer --target-dir "$out/target"
    cargo +{{ stable }} run --bin guarded --target-dir "$out/target"

    {{ driver_cargo }} install --path "$out/bloodlust-checker" --all-features --locked --root "$out/installed" \
        --target-dir "$out/target"
    export PATH="$out/installed/bin:$PATH" BLOODLUST_PIN_HOME={{ quote(pin_home) }}
    unit=(--manifest-path Cargo.toml -p consumer --bin consumer)
    cargo bloodlust inventory "${unit[@]}" --out expect.json
    cargo bloodlust check "${unit[@]}" --expect expect.json --json report.json
    jq -e '.result == "complete" and .report.verdict == "pass" and (.report.roots | length) == 3' report.json

    # the installed command also has to find a hidden clock read
    sed -i 's/sample ^ 0x55/sample ^ Instant::now().elapsed().subsec_micros() as u8/' src/main.rs
    status=0
    cargo bloodlust check "${unit[@]}" --expect expect.json --json report.json &> output.txt || status=$?
    cat output.txt
    if [[ "$status" != 1 ]] || ! grep -q 'BL101: can use the undeclared service `clock`' output.txt; then
        echo "error: expected status 1 and BL101, found status $status" >&2
        exit 1
    fi

# check that the skill for agents fits this version, and that its examples do what its text says
skill: _skill-version _skill-links _skill-examples

# fail unless the skill and its installation in the README name one version and the pinned compiler
[script]
_skill-version: _stable-check
    version=$(cargo +{{ stable }} metadata --no-deps --locked --format-version 1 \
        | jq -er '.packages[] | select(.name == "bloodlust").version')
    failed=0
    if ! grep -qF -- "Written for Bloodlust $version." skills/bloodlust/SKILL.md; then
        echo "error: skills/bloodlust/SKILL.md is not written for $version" >&2
        failed=1
    fi
    # remove the pinned compiler version before checking package versions
    # and only these words can introduce one that differs
    number='[0-9]+\.[0-9]+\.[0-9]+'
    compared="([Bb]efore|[Ss]ince|also covers) $number"
    if find skills/bloodlust -type f -exec sed -E "s/$compared//g; s/{{ pin_channel }}//g" {} + \
        | grep -oE ".{0,40}$number" | grep -v "[^0-9]${version//./\\.}\$"; then
        echo "error: the lines above name another version than $version" >&2
        failed=1
    fi
    while read -r older; do
        if ! grep -qxF -- "## $older" CHANGELOG.md; then
            echo "error: the skill compares with $older, which is not in CHANGELOG.md" >&2
            failed=1
        fi
    done < <(grep -rhoE "$compared" skills/bloodlust | grep -oE "$number" | sort -u)
    if grep -rnE "nightly-[0-9-]+" skills/bloodlust || ! grep -qF "rustup toolchain install {{ pin_channel }} " skills/bloodlust/references/checking.md; then
        echo "error: the lines above name another compiler than {{ pin_channel }}" >&2
        failed=1
    fi
    tags=$(grep -oE "v$number" README.md | sort -u)
    if [[ "$tags" != "v$version" ]]; then
        echo "error: README.md has to install the skill from v$version, found:" ${tags:-none} >&2
        failed=1
    fi
    exit "$failed"

# an installed skill has nothing around it, so its links stay inside or name a file of its release
[script]
_skill-links:
    just _links skills/bloodlust/SKILL.md skills/bloodlust/references/*.md
    failed=0
    if grep -rnE '\]\((/|[^)]*\.\./)' skills/bloodlust; then
        echo "error: the links above leave the skill" >&2
        failed=1
    fi
    for guide in skills/bloodlust/references/*.md; do
        if ! grep -qF "](references/${guide##*/})" skills/bloodlust/SKILL.md; then
            echo "error: SKILL.md does not link to $guide" >&2
            failed=1
        fi
    done
    while read -r path; do
        if [[ ! -e "$path" ]]; then
            echo "error: the skill links to $path, which this repository does not have" >&2
            failed=1
        fi
    done < <(grep -rhoE 'bloodlust/blob/v[^/]+/[^)#]+' skills/bloodlust | cut -d/ -f4-)
    exit "$failed"

# every guide has a consumer of its own, so they are checked at the same time
[script]
_skill-examples: _stable-check _pin-check
    {{ driver_cargo }} build --manifest-path checker/Cargo.toml --all-features --locked
    printf '%s\n' skills/bloodlust/references/*.md | xargs -n 1 -P 3 just _skill-guide

# run the examples of one guide in order, and compare each with the output shown below it
[script]
_skill-guide guide:
    commands=$(cargo +{{ stable }} metadata --manifest-path checker/Cargo.toml --no-deps --format-version 1 | jq -er .target_directory)
    export PATH="$commands/debug:$PATH" BLOODLUST_PIN_HOME={{ quote(pin_home) }}
    root=$PWD
    out=$(mktemp -d)
    trap 'rm -rf "$out"' EXIT
    export BLOODLUST_CACHE_DIR=$out/cache
    # the guides show plain text, and CI asks Cargo for colors
    export CARGO_TERM_COLOR=never
    touch "$out/output"
    fail() {
        echo "error: $1" >&2
        cat "$out/output" >&2
        exit 1
    }

    name=$(basename "{{ guide }}" .md)
    blocks=$out/blocks
    mkdir -p "$blocks" "$out/demo/src"
    cp Cargo.lock "$out/demo"
    printf '%s\n' '[package]' 'name = "demo"' 'edition = "2024"' '[dependencies]' \
        'bloodlust = "*"' 'mimalloc = "0.1"' '[patch.crates-io]' \
        "bloodlust = { path = \"$root\" }" \
        "bloodlust-macros = { path = \"$root/bloodlust-macros\" }" > "$out/demo/Cargo.toml"
    cd "$out/demo"

    # `03.rust,compile_fail` is the third block of its guide
    awk -v blocks="$blocks" '
        /^ *```/ {
            if (inside) { inside = 0; close(file); next }
            inside = 1
            file = sprintf("%s/%02d.%s", blocks, ++count, substr($0, index($0, "```") + 3))
            printf "" > file
            next
        }
        inside { print > file }' "$root/{{ guide }}"

    # the command prints its result after the progress of Cargo, on standard error
    judge() {
        bash -euo pipefail "$1" 2>&1 | sed -n '/^bloodlust: /,$p' > "$out/output"
    }

    ran=0
    for block in "$blocks"/*; do
        kind=${block##*/??.}
        number=$(basename "$block" ".$kind")
        printf -v next '%s/%02d.text' "$blocks" "$((10#$number + 1))"
        label="$name, block $number ($kind)"
        status=0
        : > "$out/output"
        case "$kind" in
            rust | rust,should_panic | rust,compile_fail)
                cp "$block" src/main.rs
                # a compiler can only judge the style of a program that it accepts
                cargo +{{ stable }} fmt --check &> "$out/output" || fail "$label is not formatted"
                if [[ "$kind" != rust,compile_fail ]]; then
                    cargo +{{ stable }} clippy --quiet -- -D warnings &> "$out/output" || fail "$label has warnings"
                    cargo +{{ stable }} build --quiet &> "$out/output" || fail "$label does not compile"
                fi
                cargo +{{ stable }} run --quiet &> "$out/output" || status=$?
                case "$kind:$status" in
                    rust:0 | rust,should_panic:101 | rust,compile_fail:101) ;;
                    *) fail "$label ended with status $status" ;;
                esac
                if [[ -e "$next" ]]; then
                    while read -r line; do
                        grep -qF -- "$line" "$out/output" || fail "$label did not print: $line"
                    done < "$next"
                elif [[ "$kind" != rust ]]; then
                    fail "$label does not show its error"
                fi
                ;;
            sh)
                # the installation is replaced by the checker of this revision, the version check reads it
                if ! grep -q '^rustup toolchain install' "$block"; then
                    judge "$block" || fail "$label failed"
                    if [[ -e "$next" ]]; then
                        diff "$next" "$out/output" || fail "$label printed something else"
                    fi
                    [[ "$(<"$block")" != *"cargo bloodlust check"* ]] || check=$block
                fi
                ;;
            json)
                diff <(jq -S . "$block") <(jq -S . expect.json) || fail "$label is not the inventory"
                ;;
            diff)
                # the finding below the change decides which status its check needs
                case "$(<"$next")" in
                    *BL30?:*) expected=2 ;;
                    *BL[12]0?:*) expected=1 ;;
                    *) fail "$label shows no finding" ;;
                esac
                cp src/main.rs "$out/main.rs"
                patch --quiet --strip 1 --fuzz 0 --input "$block" &> "$out/output" || fail "$label does not apply"
                cargo +{{ stable }} run --quiet &> "$out/output" || fail "$label does not run on stable"
                judge "$check" || status=$?
                [[ "$status" == "$expected" ]] || fail "$label ended with status $status"
                diff "$next" "$out/output" || fail "$label was judged differently"
                cp "$out/main.rs" src/main.rs
                ;;
            text)
                continue
                ;;
            *)
                fail "$label has no check"
                ;;
        esac
        echo "$label: ok"
        ran=$((ran + 1))
    done
    [[ "$ran" != 0 ]] || fail "$name has no example"

# fail unless every published crate, the changelog and the skill have the version of a tag such as v0.1.0
[script]
release-check $tag:
    version=${tag#v}
    versions=$(for manifest in Cargo.toml checker/Cargo.toml; do
        cargo +{{ stable }} metadata --manifest-path "$manifest" --no-deps --locked --format-version 1
    done | jq -r '.packages[] | "\(.name) \(.version)"')
    for name in {{ published }}; do
        if [[ "$tag" != "v$version" ]] || ! grep -qxF -- "$name $version" <<< "$versions"; then
            echo "error: $tag is not v and the version of $name:" $versions >&2
            exit 1
        fi
    done
    awk -v version="$version" -f .github/release-notes.awk CHANGELOG.md >/dev/null
    just _skill-version
    echo "$tag: {{ published }}"

# a release waits for CI, so CI has to run every recipe of `accept`
[script]
_ci-check:
    accepted=$(just --dump --dump-format json | jq -er '.recipes.accept.dependencies[].recipe' | sort)
    if ! diff <(echo "$accepted") <(sed -n 's/^ *- recipe: //p' .github/workflows/ci.yml | sort); then
        echo "error: ci.yml does not run exactly the recipes of \`just accept\`" >&2
        exit 1
    fi

# run every acceptance gate
accept: fmt-check clippy check stable features checker automatic skill downstream miri package
    @if [ -s docs/performance.md ]; then echo "accepted, measurements are recorded in docs/performance.md"; else echo "accepted, but docs/performance.md is missing, run \`just measure\` separately"; fi

# install every compiler needed to build the driver archive
[script]
driver-toolchains: pin-install
    for release in $(jq -r '.additional[].channel' checker/toolchain-pin.json); do
        RUSTUP_HOME={{ quote(pin_home) }} rustup toolchain install "$release" --profile minimal --no-self-update --component rustc-dev,rust-src,llvm-tools
    done

# install the C headers and libraries for the Linux release baseline
driver-sysroot:
    bash checker/dist/glibc.sh _scratch/driver-glibc

# build a paired release archive without publishing it
driver-archive: _pin-check
    {{ pin_env }} BLOODLUST_GLIBC_SYSROOT="$PWD/_scratch/driver-glibc/x86_64-conda-linux-gnu/sysroot" bash checker/dist/build.sh

# verify the archive with only a fresh minimal toolchain, building it unless already staged
[script]
driver-consumer $source="build": _pin-check
    case "$source" in
        build) just driver-archive ;;
        existing) ;;
        *) echo "expected build or existing" >&2; exit 1 ;;
    esac
    test_home=$(mktemp -d)
    trap 'rm -rf "$test_home"' EXIT
    for release in $(jq -r '.channel,.additional[].channel' checker/toolchain-pin.json); do
        {{ pin_env }} bash checker/dist/test.sh "$test_home/$release" "$release"
    done
