#!/usr/bin/env bash
# use the host C compiler and link against the Linux ABI required by the official Rust distribution
set -euo pipefail
root=${1:?supply an empty directory}
mkdir -p "$root"
unpack() {
    local file=$1.conda
    curl -fsSL "https://conda.anaconda.org/conda-forge/noarch/$file" -o "$root/$file"
    echo "$2  $root/$file" | sha256sum -c -
    unzip -p "$root/$file" 'pkg-*.tar.zst' | tar --zstd -xf - -C "$root"
}
unpack sysroot_linux-64-2.17-h4a8ded7_18 23c7ab371c1b74d01a187e05aa7240e3f5654599e364a9adff7f0b02e26f471f
unpack kernel-headers_linux-64-3.10.0-he073ed8_18 a922841ad80bd7b222502e65c07ecb67e4176c4fa5b03678a005f39fcc98be4b
