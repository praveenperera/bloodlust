#!/usr/bin/env bash
# use a private Cargo configuration even on a machine with a global compiler cache
set -euo pipefail
repo=$PWD
tools=${1:?supply the directory of the command and drivers}
sysroot=${2:?supply a reviewed Rust sysroot}
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir -p "$work"/{cargo,src,.cargo,dep/src,bin}
cp "$tools/cargo-bloodlust" "$work/bin/"
if [[ -x "$tools/bloodlust-driver" ]]; then
    cp "$tools/bloodlust-driver" "$work/bin/"
else
    cp "$tools"/bloodlust-driver-* "$work/bin/"
fi
ln -s "${CARGO_HOME:-$HOME/.cargo}/registry" "$work/cargo/registry"
export CARGO_HOME=$work/cargo BLOODLUST_CACHE_DIR=$work/cache PATH="$work/bin:$sysroot/bin:/usr/bin:/bin"
# the checks below read the output, which CI colors
export CARGO_TERM_COLOR=never
unset RUSTC_WRAPPER RUSTC_WORKSPACE_WRAPPER RUSTC_BOOTSTRAP RUSTC CARGO_TARGET_DIR CARGO_BUILD_BUILD_DIR
unset BLOODLUST_PIN_HOME BLOODLUST_DRIVER BLOODLUST_PIN_RUSTC BLOODLUST_PIN_CARGO
cd "$work"
cp "$repo/Cargo.lock" .
printf '[workspace]\n[package]\nname="probe"\nversion="0.1.0"\nedition="2024"\n[dependencies]\nbloodlust={path="%s"}\nhelper={path="dep"}\n' "$repo" >Cargo.toml
printf '[package]\nname="helper"\nversion="0.1.0"\nedition="2024"\n' >dep/Cargo.toml
printf '#[bloodlust::contract(effects())]\npub fn run() { helper::work(); }\n' >src/lib.rs
echo '{"schema":2,"package":"probe","target":{"kind":"lib","name":"probe"},"features":[],"roots":[{"path":"crate::run","effects":[],"allocation":{"kind":"unlimited"},"clauses":[]}]}' >expect.json
printf '# keep me\n[build]\njobs = 2\n' >original
cp original .cargo/config.toml
chmod 600 .cargo/config.toml
bad='pub fn work() { let _ = std::time::Instant::now(); }'
printf "%-${#bad}s\n" 'pub fn work() {}' >dep/src/lib.rs
touch -r dep/src/lib.rs stamp
cargo check --offline
refuse() {
    local message=$1
    shift
    if "$@" >log 2>&1; then cat log; exit 1; fi
    grep -F "$message" log
}
finding() {
    if cargo check --message-format=json >messages; then exit 1; fi
    jq -es --arg code "$1" 'any(.[]; .reason=="compiler-message" and .message.level=="error"
        and (.message.message|contains($code)) and any(.message.spans[];
        .is_primary and .file_name=="src/lib.rs" and .line_start==2))' messages
}
status=0
cargo bloodlust disable >log 2>&1 || status=$?
[[ $status == 2 ]]
grep -F 'automatic checks are not enabled in this directory. Missing .cargo/bloodlust.json' log
cmp original .cargo/config.toml
refuse 'wrapper conflict' env RUSTC_WRAPPER=sccache cargo-bloodlust enable
echo 'rustc-wrapper = "sccache"' >>.cargo/config.toml
cp .cargo/config.toml with-wrapper
refuse 'wrapper conflict' cargo-bloodlust enable
cmp with-wrapper .cargo/config.toml
cp original .cargo/config.toml
for restore in original missing replacement; do
    cargo bloodlust enable
    link=$(jq -r .wrapper .cargo/bloodlust.json)
    case $restore in
        original) cp original .cargo/config.toml ;;
        missing) rm .cargo/config.toml ;;
        replacement)
            cp original replacement
            echo 'rustc-workspace-wrapper = "sccache"' >>replacement
            cp replacement .cargo/config.toml ;;
    esac
    cargo bloodlust disable
    [[ ! -L $link && ! -e .cargo/bloodlust.json ]]
    if [[ $restore == missing ]]; then
        [[ ! -e .cargo/config.toml ]]
    else
        cmp "$restore" .cargo/config.toml
    fi
    cp original .cargo/config.toml
done
chmod 600 .cargo/config.toml
cargo bloodlust enable
cargo check
cargo check
# an ordinary Cargo cache can miss this change
echo "$bad" >dep/src/lib.rs
touch -r stamp dep/src/lib.rs
finding BL101
finding BL101
cargo build
cargo test
cargo bloodlust disable
cmp original .cargo/config.toml
[[ $(stat -c %a .cargo/config.toml) == 600 ]]
cargo check
cargo bloodlust enable
finding BL101
cp expect.json original-expect
jq '.roots[0].clauses = [{"kind":"copies","limit":0},{"kind":"steps"}]' original-expect >expect.json
printf '#[bloodlust::contract(effects(), no_copy, steps)]\npub fn run(b: &[u8]) { drop(b.to_vec()); drop(bloodlust::Steps::new(1)); loop {} }\n' >src/lib.rs
finding BL104
finding BL105
finding BL106
# a change in a dependency can reach a contract through several calls. Each one is marked
cp -p dep/src/lib.rs original-dep
printf 'pub fn copy(b: &[u8]) { drop(b.to_vec()) }\npub fn fresh() { drop(bloodlust::Steps::new(1)) }\npub fn spin(mut n: usize) { while n > 0 { n -= 1; } }\n' >dep/src/lib.rs
cp -p dep/Cargo.toml original-dep.toml
printf '[dependencies]\nbloodlust={path="%s"}\n' "$repo" >>dep/Cargo.toml
printf '#[bloodlust::contract(effects(), no_copy, steps)]\npub fn run(b: &[u8]) {\n    helper::copy(b);\n    helper::copy(b); helper::copy(b);\n    helper::fresh();\n    helper::fresh();\n    helper::spin(b.len());\n    helper::spin(0);\n}\n' >src/lib.rs
if cargo check --message-format=json >messages; then exit 1; fi
places() {
    jq -cs --arg code "$1" '[.[] | select(.reason=="compiler-message") | .message
        | select(.message|contains($code)) | .spans[0] | [.line_start, .column_start]]' messages
}
[[ $(places BL104) == '[[3,5],[4,5],[4,22]]' ]]
[[ $(places BL105) == '[[7,5],[8,5]]' ]]
[[ $(places BL106) == '[[5,5],[6,5]]' ]]
refuse 'BL104 cannot prove the limit of 0 logical copies, in 3 places' \
    cargo bloodlust check --manifest-path Cargo.toml -p probe --lib --expect expect.json --json result.json
[[ $(jq -c '[.report.roots[0].findings[] | [.code, .sources]]' result.json) == '[["BL104",3],["BL105",2],["BL106",2]]' ]]
mv original-dep dep/src/lib.rs
mv original-dep.toml dep/Cargo.toml
rm result.json
mv original-expect expect.json
printf '#[bloodlust::contract(effects())]\npub fn run(f: fn()) { f(); }\n' >src/lib.rs
finding BL201
sed -i 's/f();/let _ = f;/' src/lib.rs
cargo check
# replace the command behind the same wrapper path with a different executable
mv bin/cargo-bloodlust saved
printf '#!/bin/sh\necho "new checker invoked" >"%s/version"\nexit 1\n' "$work" >bin/cargo-bloodlust
chmod +x bin/cargo-bloodlust
if cargo check; then exit 1; fi
grep -F 'new checker invoked' version
mv saved bin/cargo-bloodlust
cargo check
sed -i 's/crate::run/crate::gone/' expect.json
refuse BL301 cargo check
sed -i 's/crate::gone/crate::run/' expect.json
# a build script may read more files than it lists
cat >build.rs <<'RS'
fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    println!("cargo::rustc-check-cfg=cfg(clock)");
    let code = std::fs::read_to_string("input").unwrap();
    if code.contains("Instant") { println!("cargo::rustc-cfg=clock"); }
    std::fs::write(std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap()).join("body.rs"), code).unwrap();
}
RS
printf '#[bloodlust::contract(effects())]\npub fn run() { include!(concat!(env!("OUT_DIR"), "/body.rs")); }\n' >src/lib.rs
echo '{}' >input
refuse "environment variable OUT_DIR differs" cargo check
explicit=(cargo bloodlust check --manifest-path Cargo.toml -p probe --lib --expect expect.json --json result.json)
"${explicit[@]}"
echo '{ let _ = std::time::Instant::now(); }' >input
refuse 'BL101' "${explicit[@]}"
printf '#[bloodlust::contract(effects())]\npub fn run() { #[cfg(clock)] let _ = std::time::Instant::now(); }\n' >src/lib.rs
echo '{}' >input
cargo check
echo '{ let _ = std::time::Instant::now(); }' >input
refuse 'rustc argument' cargo check
touch build.rs
finding BL101
echo 'incremental = false' >>.cargo/config.toml
cargo bloodlust disable
echo 'incremental = false' >>original
cmp original .cargo/config.toml
[[ $(stat -c %a .cargo/config.toml) == 600 ]]
rm .cargo/config.toml
cargo bloodlust enable --expect expect.json
refuse 'BL101' cargo check --release
cargo bloodlust disable
[[ ! -e .cargo/config.toml && ! -e .cargo/bloodlust.json ]]
