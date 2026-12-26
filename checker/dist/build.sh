#!/usr/bin/env bash
# build the command last so it can verify its paired driver before starting it
set -euo pipefail
export BLOODLUST_GLIBC_SYSROOT=${BLOODLUST_GLIBC_SYSROOT:?run just driver-sysroot first}
export CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER="$PWD/checker/dist/linker"
export CFLAGS_x86_64_unknown_linux_gnu="--sysroot=$BLOODLUST_GLIBC_SYSROOT"
export RUSTC_WRAPPER=""
pin=checker/toolchain-pin.json
channel=$(jq -er .channel "$pin")
host=$(jq -er .host "$pin")
compiler=$(rustc +"$channel" -vV)
grep -Fx "host: $host" <<<"$compiler"
grep -Fx "release: $channel" <<<"$compiler"
grep -Fx "commit-hash: $(jq -er .commit "$pin")" <<<"$compiler"
sysroot=$(rustc +"$channel" --print sysroot)
cargo_pin=(cargo +"$channel")
manifest=(--locked --manifest-path checker/Cargo.toml)
metadata=$("${cargo_pin[@]}" metadata "${manifest[@]}" --format-version 1)
version=$(jq -er '.packages[] | select(.name == "bloodlust-checker").version' <<<"$metadata")
rules=$(sed -n 's/^pub const RULES_VERSION: u32 = \([0-9]*\);$/\1/p' checker/src/report.rs)
out=$(jq -er .target_directory <<<"$metadata")
stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT
mkdir -p "$stage/bin" "$stage/licenses"
RUSTC_BOOTSTRAP=bloodlust_driver "${cargo_pin[@]}" build "${manifest[@]}" --release --all-features --bin bloodlust-driver
cp "$out/release/bloodlust-driver" "$stage/bin/"
digest() { sha256sum "$1" | cut -d' ' -f1; }
driver=$(digest "$stage/bin/bloodlust-driver")
BLOODLUST_DRIVER_SHA256=$driver "${cargo_pin[@]}" build "${manifest[@]}" --release --bin cargo-bloodlust
cp "$out/release/cargo-bloodlust" "$stage/bin/"
library=$(readelf -d "$stage/bin/bloodlust-driver" | sed -n 's/.*Shared library: \[\(librustc_driver-.*\.so\)\]/\1/p')
[[ -n "$library" && -f "$sysroot/lib/$library" ]]
jq -n --arg version "$version" --argjson rules "$rules" --arg rustc "$compiler" \
    --arg host "$host" --arg commit "$(jq -er .commit "$pin")" --arg library "$library" \
    --arg library_hash "$(digest "$sysroot/lib/$library")" --arg driver "$driver" \
    --arg command "$(digest "$stage/bin/cargo-bloodlust")" \
    '{checker:$version, rules:$rules, rustc:$rustc, commit:$commit, host:$host,
      library:$library, library_sha256:$library_hash, driver_sha256:$driver, command_sha256:$command}' > "$stage/manifest.json"
cp LICENSE "$stage/"
cp -r "$sysroot/share/doc/rust/"{COPYRIGHT-library.html,licenses} "$stage/licenses/"
# include upstream notices even for crates with a choice of licenses
dependencies=$("${cargo_pin[@]}" tree "${manifest[@]}" --prefix none --edges normal | awk '{print $1, $2}' | sort -u)
jq -r '.packages[] | select(.source) | [.name, .version, .manifest_path] | @tsv' <<<"$metadata" > "$stage/packages"
while IFS=$'\t' read -r name release path; do
    grep -Fxq "$name v$release" <<<"$dependencies" || continue
    dir="$stage/licenses/$name-$release"
    mkdir "$dir"
    find "$(dirname "$path")" -maxdepth 1 -type f \( -iname 'license*' -o -iname 'notice*' \) -exec cp -t "$dir" {} +
    [[ -n "$(ls -A "$dir")" ]] || { echo "missing license for $name" >&2; exit 1; }
    if [[ "$name" == libmimalloc-sys ]]; then
        find "$(dirname "$path")" -mindepth 2 -name LICENSE -exec cp {} "$dir/mimalloc-LICENSE" \;
    fi
done < "$stage/packages"
rm "$stage/packages"
for binary in "$stage"/bin/*; do
    newest=$(readelf --version-info "$binary" | grep -oE "GLIBC_[.0-9]+" | sort -Vu | tail -1)
    echo "$binary requires $newest"
    printf "%s\n" "$newest" GLIBC_2.17 | sort -VC
done
archive="bloodlust-$version-rust-$channel-$host.tar.gz"
tar -czf "$out/$archive" -C "$stage" bin licenses LICENSE manifest.json
(cd "$out" && sha256sum "$archive" > "$archive.sha256")
echo "$out/$archive"
