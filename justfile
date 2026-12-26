# checks shared by local work and CI

stable := "stable"
pin_channel := `jq -er .channel checker/toolchain-pin.json`
pin_commit := `jq -er .commit checker/toolchain-pin.json`

# private rustup home of the checker toolchain, never ~/.rustup
pin_home := env("BLOODLUST_PIN_HOME", justfile_directory() / "_scratch/rustup-pin")

default:
    @just --list

# format every workspace
fmt:
    cargo +{{ stable }} fmt --all
    cargo +{{ stable }} fmt --all --manifest-path checker/Cargo.toml
    cargo +{{ stable }} fmt --all --manifest-path fixtures/Cargo.toml

# check formatting without writing
fmt-check:
    cargo +{{ stable }} fmt --all -- --check
    cargo +{{ stable }} fmt --all --manifest-path checker/Cargo.toml -- --check
    cargo +{{ stable }} fmt --all --manifest-path fixtures/Cargo.toml -- --check

# lint everything that builds on stable, the driver is linted by `checker`
clippy:
    cargo +{{ stable }} clippy --workspace --all-targets --locked -- -D warnings
    cargo +{{ stable }} clippy --manifest-path checker/Cargo.toml --all-targets --locked -- -D warnings
    cargo +{{ stable }} clippy --manifest-path fixtures/Cargo.toml --workspace --all-targets --locked -- -D warnings

# build and test the public crates and the consumers on stable
stable:
    cargo +{{ stable }} build --workspace --locked
    cargo +{{ stable }} test --workspace --locked
    RUSTDOCFLAGS="-D warnings" cargo +{{ stable }} doc --workspace --no-deps --locked
    cargo +{{ stable }} check --manifest-path fixtures/Cargo.toml --workspace --locked

# fail unless the pinned checker toolchain is installed in its private home
pin-check:
    #!/usr/bin/env bash
    set -euo pipefail
    if [[ ! -d "{{ pin_home }}/toolchains" ]]; then
        echo "error: {{ pin_channel }} is not installed in {{ pin_home }}" >&2
        exit 1
    fi
    commit=$(RUSTUP_HOME="{{ pin_home }}" RUSTUP_AUTO_INSTALL=0 rustc "+{{ pin_channel }}" -Vv | sed -n 's/^commit-hash: //p')
    if [[ "$commit" != "{{ pin_commit }}" ]]; then
        echo "error: expected compiler {{ pin_commit }}, found ${commit:-none}" >&2
        exit 1
    fi

# build, lint and test the checker with its pinned toolchain
checker: pin-check
    RUSTUP_HOME="{{ pin_home }}" RUSTUP_AUTO_INSTALL=0 cargo "+{{ pin_channel }}" clippy --manifest-path checker/Cargo.toml --all-targets --all-features --locked -- -D warnings
    RUSTUP_HOME="{{ pin_home }}" RUSTUP_AUTO_INSTALL=0 cargo "+{{ pin_channel }}" test --manifest-path checker/Cargo.toml --all-features --locked

# run the independent consumers and their predicted failures
downstream: (_missing "downstream")

# run the allocator and ownership tests under Miri
miri: (_missing "miri")

# measure overhead on a fixed host
measure: (_missing "measure")

# run every acceptance gate
accept: fmt-check clippy stable checker downstream miri

# an unwritten gate fails so that it can never count as passed
_missing recipe:
    @echo "error: \`just {{ recipe }}\` is not implemented yet" >&2
    @exit 1
