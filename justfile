# checks shared by local work and CI

stable := "stable"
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
pin_home := absolute_path(env("BLOODLUST_PIN_HOME", "_scratch/rustup-pin"))
pin_env := "env RUSTUP_HOME=" + quote(pin_home) + " BLOODLUST_PIN_HOME=" + quote(pin_home)
pinned := pin_env + " cargo +" + pin_channel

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
    rustfmt +{{ stable }} --edition 2024 {{ mode }} src/steps/proofs.rs tests/ui/steps.rs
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
    {{ pinned }} clippy --manifest-path checker/Cargo.toml --all-features --all-targets --locked -- -D warnings

_clippy-measure: _stable-check
    @if [ -f measure/Cargo.toml ]; then set -x; cargo +{{ stable }} clippy --manifest-path measure/Cargo.toml --all-targets --locked -- -D warnings; fi

# build and test the public crates, examples, documentation and consumers on stable only
[parallel]
stable: _stable-dev _stable-release _stable-consumers _stable-graph _licenses-check _ci-check

_stable-dev: _stable-check && _docs-check
    cargo +{{ stable }} test --workspace --locked
    cargo +{{ stable }} run --locked --example scoped_encoder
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
        RUSTDOCFLAGS="-D warnings $1" {{ pinned }} doc -p bloodlust --no-deps --locked --target-dir target/docsrs "${@:2}"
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
    for page in README.md docs/scratch-memory.md docs/steps.md; do
        output=$(CARGO_MANIFEST_DIR="$PWD" rustdoc +{{ stable }} --edition 2024 --test "$page" "${search[@]}" \
            --extern "bloodlust=$runtime" --extern "mimalloc=$mimalloc" 2>&1) || { echo "$output" >&2; exit 1; }
        echo "$output"
        if ! grep -Eq '^test result: ok\. [1-9][0-9]* passed' <<< "$output"; then
            echo "error: $page has no example that runs" >&2
            exit 1
        fi
    done

    failed=0
    for page in README.md CHANGELOG.md docs/*.md {bloodlust-macros,checker,fixtures}/README.md; do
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

    services='clock|fs|net|stdio|env|process|alloc|task|tls|support|error|format|meter'
    if ! diff <(grep -oE "\"($services)::[a-z0-9-]+\"" checker/src/driver/rules.rs | tr -d '"' | sort -u) \
        <(grep -oE "\`($services)::[a-z0-9-]+\`" docs/rules-and-limits.md | tr -d '`' | sort -u); then
        echo "error: docs/rules-and-limits.md does not list exactly the rules of the checker" >&2
        failed=1
    fi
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
    {{ pinned }} build --manifest-path checker/Cargo.toml --all-features --locked

# run all tests, and require proof that the matrix of consumers ran completely
[script]
_checker-matrix:
    log=$(mktemp)
    trap 'rm -f "$log"' EXIT
    {{ pinned }} test --manifest-path checker/Cargo.toml --all-features --locked -- --show-output | tee "$log"
    if ! grep -Eq '^total: expected ([1-9][0-9]*), ran \1$' "$log"; then
        echo "error: the matrix of consumers did not run completely" >&2
        exit 1
    fi

[parallel]
_positive: (_judge "frame-demo" "--bin frame-demo" "frame-demo") (_judge "system-demo" "--bin system-demo" "system-demo") (_judge "frame-renderer" "--bin frame-renderer" "frame-renderer") (_judge "bounded-transform" "--lib" "bounded-transform") (_judge "scratch-memory" "--lib" "scratch-memory") (_judge "fixed-storage" "--lib" "fixed-storage") (_judge "cache-key" "--lib" "cache-key") (_judge "matrix-clean" "--lib" "static-matrix/clean")

# require a pass with exactly the reviewed contracts and nothing unknown
[script]
_judge package target directory:
    output=$(cargo +{{ stable }} metadata --manifest-path checker/Cargo.toml --no-deps --format-version 1 | jq -er .target_directory)
    report=$(mktemp)
    trap 'rm -f "$report"' EXIT
    BLOODLUST_PIN_HOME={{ quote(pin_home) }} "$output/debug/cargo-bloodlust" check \
        --manifest-path fixtures/Cargo.toml -p {{ package }} {{ target }} --release \
        --expect fixtures/{{ directory }}/expect.json --json "$report"
    jq -er --slurpfile expected fixtures/{{ directory }}/expect.json '
        ([.report.roots[].path] | sort) as $found
        | ($expected[0].roots | map(.path) | sort) as $reviewed
        | [.report.roots[].inferred.unknowns[]] as $unknowns
        | if .result == "complete" and .report.verdict == "pass" and $found == $reviewed and $unknowns == [] then
            "{{ package }}: \($found | length) reviewed contracts, 0 unexpected, 0 unknown"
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

# check the meter, scratch, steps and a consumer of scratch with Miri, including its default leak checks
miri: _miri-check
    MIRIFLAGS="" cargo +{{ miri_channel }} miri test --test meter_miri --test scratch --test steps --test steps_scratch --locked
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

    # the first example of the README, with the versions that this repository has locked
    mkdir -p "$out/consumer/src"
    cd "$out/consumer"
    awk '/^```rust$/ { inside = 1; next } /^```$/ { if (inside) exit } inside' "$root/README.md" > src/main.rs
    cp "$root/Cargo.lock" .
    printf '%s\n' '[package]' 'name = "consumer"' 'edition = "2024"' '[dependencies]' \
        'bloodlust = "*"' 'mimalloc = "0.1"' '[patch.crates-io]' \
        "bloodlust = { path = \"$out/bloodlust\" }" \
        "bloodlust-macros = { path = \"$out/bloodlust-macros\" }" > Cargo.toml
    cargo +{{ stable }} run --target-dir "$out/target"

    {{ pinned }} install --path "$out/bloodlust-checker" --all-features --locked --root "$out/installed" \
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

# fail unless every published crate and the changelog have the version of a tag such as v0.1.0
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
    if ! grep -qxF -- "## $version" CHANGELOG.md; then
        echo "error: CHANGELOG.md has no entry for $version" >&2
        exit 1
    fi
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
accept: fmt-check clippy stable features checker downstream miri package
    @if [ -s docs/performance.md ]; then echo "accepted, measurements are recorded in docs/performance.md"; else echo "accepted, but docs/performance.md is missing, run \`just measure\` separately"; fi
