#!/usr/bin/env bash
# build the harness here, then run it with only the archive and a new minimal toolchain
set -euo pipefail
channel=${2:-$(jq -er .channel checker/toolchain-pin.json)}
commit=$(jq -er --arg release "$channel" '[.,.additional[]][] | select(.channel==$release) | .commit' checker/toolchain-pin.json)
host=$(jq -er .host checker/toolchain-pin.json)
root=${1:?supply an empty absolute directory}
RUSTC_BOOTSTRAP=bloodlust_driver cargo +"$channel" test --all-features --locked \
    --manifest-path checker/Cargo.toml --bin bloodlust-driver
[[ $root = /* && ! -e "$root" ]]
mkdir -p "$root"/{home,cargo,rustup,tmp,consumer,reports}
RUSTC_BOOTSTRAP=bloodlust_driver cargo +"$channel" test --all-features --locked \
    --manifest-path checker/Cargo.toml --test e2e_matrix --no-run --message-format=json \
    | jq -er 'select(.target.name == "e2e_matrix" and .executable) | .executable' > "$root/test-path"
cp "$(cat "$root/test-path")" "$root/matrix"
rm "$root/test-path"
out=$(cargo +"$channel" metadata --no-deps --manifest-path checker/Cargo.toml --format-version 1 | jq -er .target_directory)
version=$(cargo +"$channel" metadata --no-deps --manifest-path checker/Cargo.toml --format-version 1 | jq -er '.packages[0].version')
archive="bloodlust-$version-$host.tar.gz"
(cd "$out" && sha256sum -c "$archive.sha256")
tar -xzf "$out/$archive" -C "$root/consumer"
if [[ $channel == "$(jq -er .channel checker/toolchain-pin.json)" ]]; then
    bash checker/dist/mismatches.sh "$root/consumer"
fi
tar --exclude=target -cf - README.md Cargo.toml Cargo.lock src examples bloodlust-macros fixtures | tar -xf - -C "$root/consumer"
cp checker/tests/automatic{,-regressions}.sh checker/tests/driver-start.sh "$root/"
clean=(env -i HOME="$root/home" CARGO_HOME="$root/cargo" RUSTUP_HOME="$root/rustup"
    RUSTUP_AUTO_INSTALL=0 CUDA_VISIBLE_DEVICES="" TMPDIR="$root/tmp" PATH=/usr/bin:/bin)
rustup=$(command -v rustup)
cd "$root"
"${clean[@]}" "$rustup" toolchain install "$channel" --profile minimal --no-self-update
"${clean[@]}" "$rustup" component list --installed | sort > installed
diff -u <(printf '%s-%s\n' cargo "$host" rust-std "$host" rustc "$host") installed
cat installed
sysroot="$root/rustup/toolchains/$channel-$host"
"${clean[@]}" LD_LIBRARY_PATH="$sysroot/lib" ldd "consumer/bin/bloodlust-driver-$commit" | tee loaded
grep -F "$sysroot/lib/librustc_driver-" loaded
grep -F "$sysroot/lib/libLLVM" loaded
printf '[build]\njobs = 6\n' > "$root/cargo/config.toml"
# cargo fetch has no access to the build machine's cargo config or crate cache
"${clean[@]}" RUSTC="$sysroot/bin/rustc" "$sysroot/bin/cargo" fetch --locked --manifest-path consumer/fixtures/Cargo.toml
"${clean[@]}" RUSTC="$sysroot/bin/rustc" "$sysroot/bin/cargo" fetch --locked --manifest-path consumer/Cargo.toml
"${clean[@]}" BLOODLUST_TEST_COMMIT="$commit" BLOODLUST_TEST_CONSUMER="$root/consumer" BLOODLUST_TEST_REPORTS="$root/reports" \
    BLOODLUST_PIN_HOME="$root/rustup" ./matrix --show-output
cd consumer
# a test project below the builder's home would inherit its ancestor .cargo/config.toml
"${clean[@]}" TMPDIR=/tmp bash ../automatic.sh "$root/consumer/bin" "$sysroot"
"${clean[@]}" TMPDIR=/tmp bash ../automatic-regressions.sh "$root/consumer/bin" "$sysroot"
"${clean[@]}" TMPDIR=/tmp bash ../driver-start.sh "$root/consumer/bin" "$sysroot"
