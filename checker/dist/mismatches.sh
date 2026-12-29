#!/usr/bin/env bash
# test on copies, so no driver in the original archive or compiler installation can change
set -euo pipefail
prefix=${1:?supply the extracted archive directory}
root=$(mktemp -d)
trap 'rm -rf "$root"' EXIT
cp -r "$prefix/bin" "$root/"
pin=checker/toolchain-pin.json
release=$(jq -er .channel "$pin")
commit=$(jq -er .commit "$pin")
host=$(jq -er .host "$pin")
schema=$(sed -n 's/^pub const REPORT_SCHEMA: u32 = \([0-9]*\);$/\1/p' checker/src/report.rs)
driver=$root/bin/bloodlust-driver-$commit
rustc=$(rustup which --toolchain "$release" rustc)
sysroot=$(dirname "$(dirname "$rustc")")
cp "$driver" "$root/original"
expect=$PWD/fixtures/frame-renderer/expect.json
manifest=$PWD/fixtures/Cargo.toml
cd "$root"
unset BLOODLUST_PIN_HOME BLOODLUST_DRIVER BLOODLUST_PIN_RUSTC BLOODLUST_PIN_CARGO RUSTUP_TOOLCHAIN RUSTC
export RUSTC_WRAPPER='' RUSTUP_AUTO_INSTALL=0
PATH="$root/bin:$(dirname "$(command -v rustup)"):/usr/bin:/bin"
check=(cargo-bloodlust check --manifest-path "$manifest" -p frame-renderer --bin frame-renderer --expect "$expect" --json result.json)
refuse() {
    local status=0
    "${check[@]}" >log 2>&1 || status=$?
    [[ $status == 2 ]] || { cat log; exit 1; }
    jq -er --arg text "$1" 'select(.result=="tool-failure" and (.message|contains($text))) | .message' result.json
}
printf '[toolchain]\nchannel = "%s"\n' "$release" > rust-toolchain.toml
rm "$driver"
refuse "missing bloodlust-driver for Rust $release"
cp original "$driver"
printf x >> "$driver"
refuse "wrong or damaged driver"
cp original "$driver"
# an AArch64 ELF machine type on an otherwise intact driver
printf '\267\000' | dd of="$driver" seek=18 bs=1 conv=notrunc status=none
refuse "wrong or damaged driver"
cp original "$driver"
fake() {
    printf '#!/bin/sh\ncat <<END\nrelease: %s\nhost: %s\ncommit-hash: %s\nEND\n' "$1" "$2" "$3" > compiler
    chmod +x compiler
    export BLOODLUST_PIN_RUSTC=$root/compiler
}
fake "$release" "$host" 0000000000000000000000000000000000000000
refuse "expected commit-hash"
fake "$release" aarch64-unknown-linux-gnu "$commit"
refuse "expected host"
fake 1.100.1 "$host" "$commit"
refuse "unsupported Rust 1.100.1"
grep -F "expected release $release" result.json
fake 1.102.0-beta.1 "$host" "$commit"
refuse 'unsupported Rust 1.102.0-beta.1'
unset BLOODLUST_PIN_RUSTC
mkdir -p incomplete/bin
ln -s "$rustc" incomplete/bin/rustc
ln -s "$sysroot/bin/cargo" incomplete/bin/cargo
# shellcheck disable=SC2016
printf '#!/bin/sh\nif [ "$1" = --print ]; then echo "%s/incomplete"; else exec "%s" "$@"; fi\n' "$root" "$rustc" > compiler
export BLOODLUST_PIN_RUSTC=$root/compiler
unset LD_LIBRARY_PATH
refuse "Rust $release"

# even a sysroot with usable libraries must not redirect the reviewed rules
ln -s "$sysroot/lib" incomplete/lib
echo 'pub fn identity(x: u8) -> u8 { x }' >lib.rs
jq -n --argjson schema "$schema" --arg host "$host" --arg path "$root/report.json" \
    '{$schema,run_id:"sysroot-test",report_path:$path,package:"probe",target:{kind:"lib",name:"probe"},host:$host,profile:"dev"}' > request.json
if LD_LIBRARY_PATH="$sysroot/lib" CARGO_PRIMARY_PACKAGE=1 CARGO_PKG_NAME=probe \
    BLOODLUST_DRIVER_REQUEST="$root/request.json" "$driver" "$rustc" --crate-name probe \
    --crate-type lib --target "$host" --sysroot "$root/incomplete" --emit metadata lib.rs >log 2>&1; then
    exit 1
fi
grep -F 'unreviewed sysroot' log
[[ ! -e report.json ]]
