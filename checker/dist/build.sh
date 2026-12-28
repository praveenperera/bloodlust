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
cargo_pin=(cargo +"$channel")
manifest=(--locked --manifest-path checker/Cargo.toml)
metadata=$("${cargo_pin[@]}" metadata "${manifest[@]}" --format-version 1)
version=$(jq -er '.packages[] | select(.name == "bloodlust-checker").version' <<<"$metadata")
rules=$(sed -n 's/^pub const RULES_VERSION: u32 = \([0-9]*\);$/\1/p' checker/src/report.rs)
out=$(jq -er .target_directory <<<"$metadata")
stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT
mkdir -p "$stage/bin" "$stage/licenses"
digest() { sha256sum "$1" | cut -d' ' -f1; }
jq -er '[., .additional[]] | .[] | [.channel,.commit,.host] | @tsv' "$pin" > "$stage/releases"
while IFS=$'\t' read -r release commit platform; do
    [[ $platform == "$host" ]]
    compiler=$(rustc +"$release" -vV)
    grep -Fx "host: $host" <<<"$compiler"
    grep -Fx "release: $release" <<<"$compiler"
    grep -Fx "commit-hash: $commit" <<<"$compiler"
    sysroot=$(rustc +"$release" --print sysroot)
    RUSTC_BOOTSTRAP=bloodlust_driver cargo +"$release" build "${manifest[@]}" --release --all-features --bin bloodlust-driver
    driver="$stage/bin/bloodlust-driver-$commit"
    cp "$out/release/bloodlust-driver" "$driver"
    library=$(readelf -d "$driver" | sed -n 's/.*Shared library: \[\(librustc_driver-.*\.so\)\]/\1/p')
    [[ -n "$library" && -f "$sysroot/lib/$library" ]]
    jq -n --arg rustc "$compiler" --arg commit "$commit" --arg library "$library" \
        --arg library_hash "$(digest "$sysroot/lib/$library")" --arg driver "$(digest "$driver")" \
        '{rustc:$rustc, commit:$commit, library:$library, library_sha256:$library_hash, driver_sha256:$driver}' >> "$stage/drivers"
    mkdir "$stage/licenses/rust-$release"
    cp -r "$sysroot/share/doc/rust/"{COPYRIGHT-library.html,licenses} "$stage/licenses/rust-$release/"
done < "$stage/releases"
drivers=$(jq -cs 'map({key:.commit,value:.driver_sha256}) | from_entries' "$stage/drivers")
BLOODLUST_DRIVERS=$drivers "${cargo_pin[@]}" build "${manifest[@]}" --release --bin cargo-bloodlust
cp "$out/release/cargo-bloodlust" "$stage/bin/"
jq -s --arg version "$version" --argjson rules "$rules" --arg host "$host" \
    --arg command "$(digest "$stage/bin/cargo-bloodlust")" \
    '{checker:$version, rules:$rules, host:$host, drivers:., command_sha256:$command}' "$stage/drivers" > "$stage/manifest.json"
cp LICENSE "$stage/"
# include upstream notices even for crates with a choice of licenses
dependencies=$("${cargo_pin[@]}" tree "${manifest[@]}" --prefix none --edges normal | awk '{print $1, $2}' | sort -u)
jq -r '.packages[] | select(.source) | [.name, .version, .manifest_path] | @tsv' <<<"$metadata" > "$stage/packages"
while IFS=$'\t' read -r name release path; do
    grep -Fxq "$name v$release" <<<"$dependencies" || continue
    dir="$stage/licenses/$name-$release"
    mkdir "$dir"
    find "$(dirname "$path")" -maxdepth 1 -type f \( -iname 'license*' -o -iname 'notice*' \) -exec cp -t "$dir" {} +
    # some packages leave the text out, so it comes from the commit in their .cargo_vcs_info.json
    if [[ -z "$(ls -A "$dir")" && -d "checker/dist/licenses/$name-$release" ]]; then
        cp "checker/dist/licenses/$name-$release/"* "$dir/"
    fi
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
archive="bloodlust-$version-$host.tar.gz"
tar -czf "$out/$archive" -C "$stage" bin licenses LICENSE manifest.json
(cd "$out" && sha256sum "$archive" > "$archive.sha256")
echo "$out/$archive"
