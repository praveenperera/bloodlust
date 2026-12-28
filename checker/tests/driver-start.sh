#!/usr/bin/env bash
# compare the compiler environment with a plain offline build
set -euo pipefail
repo=$PWD
tools=${1:?supply the directory of the command and driver}
sysroot=${2:?supply a reviewed Rust sysroot}
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir -p "$work"/{cargo,src}
ln -s "${CARGO_HOME:-$HOME/.cargo}/registry" "$work/cargo/registry"
export CARGO_HOME=$work/cargo BLOODLUST_CACHE_DIR=$work/cache PATH="$tools:$sysroot/bin:/usr/bin:/bin"
export CARGO_NET_OFFLINE=true CARGO_BUILD_JOBS=2 CARGO_TERM_COLOR=never LD_LIBRARY_PATH=/caller/lib
unset RUSTC_WRAPPER RUSTC_WORKSPACE_WRAPPER RUSTC_BOOTSTRAP RUSTC CARGO_TARGET_DIR CARGO_BUILD_BUILD_DIR
unset BLOODLUST_DRIVER BLOODLUST_PIN_RUSTC BLOODLUST_PIN_CARGO BLOODLUST_PIN_HOME
cd "$work"
cp "$repo/Cargo.lock" .
cat >Cargo.toml <<TOML
[workspace]
exclude = ["tagged", "runtime"]
[package]
name = "probe"
edition = "2024"
[dependencies]
bloodlust = { path = "$repo" }
TOML
cat >build.rs <<'RS'
fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    println!("cargo:rustc-env=LD_LIBRARY_PATH=/script lib::/other");
}
RS
cat >src/main.rs <<'RS'
#[bloodlust::contract(effects(), no_panic)]
fn value() -> &'static str { env!("LD_LIBRARY_PATH") }
const _: () = assert!(matches!(env!("LD_LIBRARY_PATH").as_bytes(), b"/script lib::/other"));
fn main() {
    assert_eq!(Some(value()), option_env!("LD_LIBRARY_PATH"));
    print!("{}", value());
}
RS
echo '{"schema":2,"package":"probe","target":{"kind":"bin","name":"probe"},"features":[],"roots":[{"path":"crate::value","effects":[],"allocation":{"kind":"unlimited"},"clauses":[{"kind":"no-panic"}]}]}' >expect.json
unit=(--manifest-path Cargo.toml -p probe --bin probe --release)
check=(cargo bloodlust check "${unit[@]}" --expect expect.json --json check.json)
build=(cargo bloodlust build "${unit[@]}" --expect expect.json --json build.json)
compare_builds() {
    cargo build --release --offline
    target/release/probe >plain
    echo "plain Cargo sees '$(cat plain)'"
    "${check[@]}"
    jq -e '.result == "complete" and .report.verdict == "pass"' check.json
    "${build[@]}"
    target/bloodlust/release/probe >checked
    cmp plain checked
    cargo bloodlust verify --artifact target/bloodlust/release/probe --report build.json
}
reject_private_path() {
    local code=0
    "$@" >log 2>&1 || code=$?
    if [[ $code == 0 ]] || ! grep -F 'compiler setting `BLOODLUST_DRIVER_LIB` changed' log; then
        echo "private path $origin failed, exit $code" >&2
        cat log >&2
        exit 1
    fi
}
mkdir -p .cargo
cp build.rs original
cargo metadata --format-version 1 >/dev/null
for origin in script config; do
    cargo bloodlust enable
    if [[ $origin == script ]]; then
        sed -i '/^fn main()/a\    println!("cargo::rustc-env=BLOODLUST_DRIVER_LIB=/wrong");' build.rs
    else
        printf '\n[env]\nBLOODLUST_DRIVER_LIB="/wrong"\n' >>.cargo/config.toml
    fi
    reject_private_path "${check[@]}"
    jq -e '.result == "tool-failure"' check.json
    reject_private_path cargo check --release
    cargo bloodlust disable
    cp original build.rs
    rm -f .cargo/config.toml
done
rm original
cp build.rs saved-build
cp src/main.rs saved-main
echo "not a library" >libz.so.1
for path in '/caller/lib;' ';' ';;' 'a;:b'; do
    printf 'fn main() { println!("cargo::rustc-env=LD_LIBRARY_PATH=%s"); }\n' "$path" >build.rs
    sed "s|/script lib::/other|$path|g" saved-main >src/main.rs
    "${check[@]}" >log 2>&1 || { echo "loader failed for $path" >&2; cat log >&2; exit 1; }
    jq -e '.result == "complete" and .report.verdict == "pass"' check.json
    echo "loader preserved $path"
done
rm libz.so.1
mv saved-build build.rs
mv saved-main src/main.rs
compare_builds
[[ $(cat plain) == '/script lib::/other' ]]
cargo bloodlust inventory "${unit[@]}" --out found.json
diff -u <(jq -S . expect.json) <(jq -S . found.json)
cargo bloodlust review "${unit[@]}" --expect expect.json
cargo bloodlust enable
cargo check --release
# the same environment still has to reveal a violation, even after a pass
sed -i 's/{ env!/{ let _ = std::time::Instant::now(); env!/' src/main.rs
if cargo check --release >log 2>&1; then cat log; exit 1; fi
grep -F BL101 log
for name in CARGO_PKG_NAME OUT_DIR; do
    printf 'fn main() { println!("cargo:rustc-env=LD_LIBRARY_PATH=/script lib::/other"); println!("cargo:rustc-env=%s=changed"); }\n' "$name" >build.rs
    if cargo check --release >log 2>&1; then cat log; exit 1; fi
    grep -F "$name" log
done
cargo bloodlust disable
sed -i 's/let _ = std::time::Instant::now(); //;s|/script lib::/other|/caller/lib|' src/main.rs
for name in BLOODLUST_DRIVER_REQUEST BLOODLUST_MACHINE_REQUEST BLOODLUST_EMIT_MARKERS CARGO_BIN_NAME; do
    printf 'fn main() { println!("cargo::rustc-env=%s=changed"); }\n' "$name" >build.rs
    code=0
    "${check[@]}" >log 2>&1 || code=$?
    [[ $code == 2 ]] && grep -F "\`$name\`" log || { cat log; exit 1; }
    jq -e '.result == "tool-failure"' check.json
done
cat >build.rs <<'RS'
fn main() {
    if std::env::var_os("BLOODLUST_MACHINE_REQUEST").is_some() {
        println!("cargo:rustc-env=BLOODLUST_MACHINE_REQUEST=changed");
    }
}
RS
code=0
"${build[@]}" >log 2>&1 || code=$?
[[ $code == 2 ]] && grep -F 'compiler setting `BLOODLUST_MACHINE_REQUEST` changed' log || { cat log; exit 1; }
jq -e '.result == "tool-failure"' build.json
rm build.rs
compare_builds
[[ $(cat plain) == '/caller/lib' ]]
# the loader must preserve the distinction even when the caller supplies no directory
cat >src/main.rs <<'RS'
#[bloodlust::contract(effects(), no_panic)]
fn value() -> Option<&'static str> { option_env!("LD_LIBRARY_PATH") }
fn main() { print!("{:?}", value()); }
RS
echo "not a library" >libz.so.1
for path in empty absent; do
    if [[ $path == empty ]]; then export LD_LIBRARY_PATH=; else unset LD_LIBRARY_PATH; fi
    cargo clean -p probe --release
    compare_builds
    if [[ $path == empty ]]; then [[ $(cat plain) == 'Some("")' ]]; fi
    cargo bloodlust enable
    # exercise the version probe, nested build and diagnostic driver in one automatic check
    LD_DEBUG=files LD_DEBUG_OUTPUT="$work/loader" cargo check --release
    awk '/calling init: .*libz\.so\.1$/ {
        if ($NF !~ /^\/(usr\/)?lib(64)?\//) exit 1
        loaded++
    } END { if (!loaded) exit 1 }' loader.*
    rm loader.*
    cargo bloodlust disable
done
rm libz.so.1

# both the selected crate and a dependency can attach a revision to their version
mkdir -p tagged/src
mkdir -p .cargo
printf '[env]\nRUSTC_BOOTSTRAP = "1"\n' >.cargo/config.toml
echo 'tagged = { path = "tagged" }' >>Cargo.toml
printf '[package]\nname="tagged"\nedition="2024"\n' >tagged/Cargo.toml
cat >tagged/build.rs <<'RS'
fn main() {
    println!("cargo::rustc-env=CARGO_PKG_VERSION=1.2.3+dep");
    println!("cargo::rustc-env=CARGO_CRATE_NAME=custom");
    println!("cargo::rustc-env=CARGO_BIN_NAME=helper");
    println!("cargo::rustc-env=CARGO_INCREMENTAL=1");
    println!("cargo::rustc-env=CARGO=/project/cargo");
    for name in ["RUSTC", "SYSROOT", "RUSTUP_AUTO_INSTALL", "CARGO_TARGET_DIR",
        "CARGO_BUILD_BUILD_DIR", "RUSTC_WRAPPER", "CARGO_BUILD_RUSTC_WRAPPER",
        "RUSTC_WORKSPACE_WRAPPER", "CARGO_BUILD_RUSTC_WORKSPACE_WRAPPER"] {
        println!("cargo::rustc-env={name}=from-script");
    }
}
RS
cat >tagged/src/lib.rs <<'RS'
pub const TAG: &str = concat!(env!("CARGO_PKG_VERSION"), " ", env!("CARGO_CRATE_NAME"),
    " ", env!("CARGO_INCREMENTAL"), " ", env!("CARGO"), " ", env!("CARGO_BIN_NAME"));
const _: () = {
    assert!(matches!(env!("RUSTC_BOOTSTRAP").as_bytes(), b"1"));
    macro_rules! supplied {
        ($key:literal) => { assert!(matches!(env!($key).as_bytes(), b"from-script")) };
    }
    supplied!("RUSTC");
    supplied!("SYSROOT");
    supplied!("RUSTUP_AUTO_INSTALL");
    supplied!("CARGO_TARGET_DIR");
    supplied!("CARGO_BUILD_BUILD_DIR");
    supplied!("RUSTC_WRAPPER");
    supplied!("CARGO_BUILD_RUSTC_WRAPPER");
    supplied!("RUSTC_WORKSPACE_WRAPPER");
    supplied!("CARGO_BUILD_RUSTC_WORKSPACE_WRAPPER");
};
RS
cat >build.rs <<'RS'
fn main() {
    println!("cargo::rustc-env=CARGO_PKG_VERSION=2.0.0+app");
    println!("cargo::rustc-env=CARGO_PRIMARY_PACKAGE=primary");
}
RS
cat >src/main.rs <<'RS'
#[bloodlust::contract(effects(), no_panic)]
fn value() -> &'static str { env!("CARGO_PKG_VERSION") }
const _: () = assert!(matches!(env!("CARGO_PKG_VERSION").as_bytes(), b"2.0.0+app"));
fn main() { print!("{} {}", value(), tagged::TAG); }
RS
compare_builds
[[ $(cat plain) == '2.0.0+app 1.2.3+dep custom 1 /project/cargo helper' ]]
cargo bloodlust enable
cargo check --release
cargo bloodlust disable
printf '[env]\nBLOODLUST_EMIT_MARKERS = "wrong"\n' >.cargo/config.toml
code=0
"${check[@]}" >log 2>&1 || code=$?
[[ $code == 2 ]] && grep -F 'compiler setting `BLOODLUST_EMIT_MARKERS` changed' log || { cat log; exit 1; }
jq -e '.result == "tool-failure"' check.json
printf '[env]\nRUSTC_BOOTSTRAP = "1"\n' >.cargo/config.toml

reject_setting() {
    local code=0
    "${check[@]}" >log 2>&1 || code=$?
    [[ $code == 2 ]] && grep -F "build script of \`$1\` sets \`$2\`" log || { cat log; exit 1; }
    jq -e '.result == "tool-failure"' check.json
}
cp tagged/build.rs original
sed -i '/^fn main()/a\    println!("cargo::rustc-env=CARGO_PRIMARY_PACKAGE=1");' tagged/build.rs
reject_setting tagged CARGO_PRIMARY_PACKAGE
mv original tagged/build.rs

# the same directive on the runtime could hide it from the driver
mkdir runtime
cp -R "$repo"/{Cargo.toml,Cargo.lock,src,bloodlust-macros,examples,README.md} runtime/
sed -i 's|^bloodlust = .*|bloodlust = { path = "runtime" }|' Cargo.toml
echo 'fn main() { println!("cargo::rustc-env=CARGO_PKG_VERSION=0.0.0+other"); }' >runtime/build.rs
cargo build --release --offline
reject_setting bloodlust CARGO_PKG_VERSION
