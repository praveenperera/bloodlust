# Binary releases of the checker

A prebuilt driver matched to your stable release uses the private compiler interfaces in that release. It needs the same commit, host and reviewed standard library. Its archive contains no compiler.

## Verify a release

Download the archive and checksum from the [GitHub release](https://github.com/praveenperera/bloodlust/releases) for the library version. Before extracting anything, verify that GitHub attests to the archive digest for the release workflow and tag. For example, for 0.2.0 use a current GitHub CLI and run

```sh
repo=praveenperera/bloodlust
archive=bloodlust-0.2.0-x86_64-unknown-linux-gnu.tar.gz
gh attestation verify "$archive" --repo "$repo" --source-ref refs/tags/v0.2.0 \
    --signer-workflow "$repo/.github/workflows/release.yml"
sha256sum -c "$archive.sha256"
```

Both commands must succeed. Follow the [installation instructions](cli.md#install-the-release-archive) to use the binaries with a minimal stable toolchain.

## Build and check an archive

From a checkout with the [development components](pin-upgrade.md) installed for all releases (`just driver-toolchains`), run `just driver-sysroot` once, then `just driver-consumer`. This builds the command and drivers, then runs the fixture matrix in a fresh home for each minimal Rust installation. It requires network access for rustup and the fixture dependencies. Use `just driver-archive` to build only.

The archive in `checker/target` includes one command and a driver per reviewed compiler, a manifest, the Apache-2.0 license, Rust's library notices and the licenses of the linked dependencies. The manifest records the full compiler version, host, commit, compiler library name and SHA-256, checker and rules versions, and SHA-256 of each binary.

Verify the archive checksum through a trusted release channel before extracting it. A checksum sent alongside an archive protects against a damaged download. Anyone who can replace both files can change the checksum too. The installed command has a separate check on its driver. The driver digest is compiled into the command after the driver is built. Replacing the driver alone fails before it runs.

## How Clippy ships

In Rust 1.101.0 the [bootstrap tool builder](https://github.com/rust-lang/rust/blob/1.101.0/src/bootstrap/src/core/build_steps/tool.rs) uses `ToolRustcPrivate` for both Clippy executables. [Bootstrap Cargo](https://github.com/rust-lang/rust/blob/1.101.0/src/bootstrap/src/core/builder/cargo.rs) enables unstable features during the Rust build. The [distribution step](https://github.com/rust-lang/rust/blob/1.101.0/src/bootstrap/src/core/build_steps/dist.rs) packages the two binaries and legal files. The [release manifest](https://github.com/rust-lang/rust/blob/1.101.0/src/tools/build-manifest/src/main.rs) lists the component for each host so rustup can update it with the compiler.

[`cargo clippy`](https://github.com/rust-lang/rust/blob/1.101.0/src/tools/clippy/src/main.rs) starts Cargo with a workspace wrapper and `CLIPPY_ARGS`. The [driver](https://github.com/rust-lang/rust/blob/1.101.0/src/tools/clippy/src/driver.rs) sets the MIR optimization level in a compiler callback, tracks settings for rebuilds and respects an explicit sysroot. Its Linux runpath is `$ORIGIN/../lib`. [rustc](https://github.com/rust-lang/rust/blob/1.101.0/compiler/rustc_session/src/filesearch.rs) can find the sysroot from its loaded library.

Bloodlust needs bodies from dependencies outside the workspace too. It runs the driver on target dependencies and sets the search path for the selected compiler libraries. Only the driver build requests private interfaces.

## Linux baseline

The release build uses the host GCC with glibc 2.17 headers and libraries from the checksum-pinned conda-forge sysroot. The build checks the ELF version requirements of both executables against glibc 2.17, the minimum for Rust on this host. Install GCC, binutils, curl, unzip, tar and zstd on a Debian or Ubuntu build host. The host's `libgcc_s` is used only for linking. The destination system supplies its own runtime libraries.

## Compare releases

Set `BLOODLUST_TEST_REPORTS` to a new directory for each matrix run. Use the same inputs and require every control to run. Include the same project reports in both directories. Run

```sh
bash checker/dist/compare.sh 105 checker/dist/nightly-to-1.101.moves \
    "$old_reports" "$old_library" "$old_project" \
    "$new_reports" "$new_library" "$new_project"
```

Supply the expected number of records, both absolute `rust-src` library directories and both absolute project roots. Each row in the moves file gives a library path, the old line and the new line separated by spaces. Start with an empty file on a new release. Review each move in context. The tool requires the two lines to have identical text. It compares complete records including duplicates, except for run and compiler IDs, installation paths, project roots, the matrix's temporary vendor directory and those reviewed moves. Check the compiler IDs against the release manifest separately. A changed finding, unknown, graph size, column or witness still fails the comparison.

## Match the project

The command asks the project's `rustc` for its release, full commit and host. A rustup proxy on `PATH` respects the project's toolchain file. The command uses the Cargo and standard library of that installation. It requires the file `bloodlust-driver-<commit>` beside the command or on `PATH` and verifies its digest. Install the whole archive to switch between supported projects without reinstalling the checker. A local build from source has an unversioned driver for its build compiler only.

The primary release in the registry is the default for development in an explicitly selected `BLOODLUST_PIN_HOME`. The other reviewed releases are listed in `additional`. Leave this override unset to use normal project selection.

## Installation choices

Use one archive per host. A minimal Rust installation supplies `rustc`, `cargo`, `rust-std`, the compiler library and LLVM. The archive supplies `cargo-bloodlust` and the drivers. The command sets the library search path for each invocation. A minimal installation has the same checks as a development installation. Standard library locations can lack local source text. Install `rust-src` to read it.

| Method | Integrity and cost |
|---|---|
| Extract the archive | Verify the whole archive first. The command checks the selected driver on every run. No network request for a driver at check time |
| Build from source | Use the matching `rustc-dev` and `llvm-tools` components and the locked dependency graph. Keep the locally built pair together. This command has no embedded driver digest |
| Explicit driver download | A possible separate install command could fetch only a driver whose digest is already in the trusted command. A new compiler still requires a command update |
| `cargo binstall` | Would need release metadata and an installation layout that keeps the command and every commit-named driver together, plus authenticated archives. The package's ordinary binary names do not describe that layout |
| Hidden pinned compiler | An installer could also fetch a second compiler with consent. That costs a separate toolchain and checks a different build. The current archive omits it |

The local build produces checksums only. The library hash in the manifest identifies the build input. The driver checks the compiler identity and rustc's strict version hashes for the loaded standard crates. The installation of Rust itself must be trusted.

## Release work

The [archive workflow](../.github/workflows/drivers.yml) runs one Linux job for every push to `master`, for every release and on request. It builds each driver with its own compiler, then builds the command with the driver digests. It checks the binary requirements and tests the extracted archive with a new minimal Rust installation per release. The tests include loader errors, driver substitutions, the fixture matrix, compiler diagnostics and the second unchanged check. The workflow has read access and does not publish artifacts.

The checker currently supports Rust 1.101.0 on x86-64 Linux. The library and macros support Rust 1.100 and later. Each patch release also needs an exact match. For each new release:

1. Use a beta with published development components to find compiler API changes early. Keep that work outside the release registry. Run the [review procedure](pin-upgrade.md) again against the final compiler. A beta binary cannot stand in for the final driver.
2. Review the standard library paths, bodies, intrinsics and library hashes for the host. Keep version-dependent definitions separate. Compare reports from identical inputs, including unknowns and source positions. A new name needs a source review even if every verdict stays the same.
3. Run the full tests for every supported release and check the archive with minimal installations. Sign and distribute a release only after these checks. Until then a new compiler gets an unsupported Rust error. Use a reviewed release for the project or wait for a matching archive.

For planning, allow half a day to a day of engineering review per compiler on this host. This is an estimate, with extra time for compiler API or rule changes. There is no guaranteed release-day update. Rust builds Clippy in the same tree and can change both sides of an interface together. Only the Rust project can add official rustup components or provide its host build fleet. A separate project must track beta, maintain its adapters, test each host and distribute its own archives.

A build with local caches took 26 seconds for the Rust 1.101.0 driver and 24 seconds for the command on a shared Ryzen 9 9950X. The driver was about 1.3 MB and the command 3.5 MB. A minimal Rust 1.101.0 installation used 582 MiB. The 258-control matrix took about 65 seconds per stable compiler on that machine. Allow additional time and disk for toolchains, development components, cold builds and the other tests. Store one archive and its authenticated manifest per checker version and host.

Each additional host needs a native job for every supported compiler, reviewed standard crate hashes, host-specific rules and a minimal consumer. Linux AArch64 needs its own linker baseline and platform code review. Apple Silicon needs Mach-O library lookup, a deployment target, Developer ID signing and notarization for distribution. Windows needs a port of the Unix process, filesystem and signal handling, DLL discovery and a Windows installer. Only `x86_64-unknown-linux-gnu` has been tested. The glibc floor is checked from ELF requirements, without a test on a glibc 2.17 system.

Include Bloodlust's Apache-2.0 license, applicable copyright and attribution notices, library licenses and notices for statically linked dependencies. Keep the license of bundled native code such as mimalloc. Recheck the archive contents when dependencies change. Distributing a compiler would add its own components and third-party notices.

## Evidence for the compiler choice

**Stable compiler through private interfaces.** The official stable distributions include `rustc-dev` for this host. The driver configures MIR encoding, optimization and inlining through compiler callbacks. It does not enable unstable syntax for the project. For example, the ordinary and analyzed builds of `proc-macro2` 1.0.112 produced identical build script output. The driver tests also require the compiler to reject a project feature gate.

The move from `nightly-2026-11-10` to 1.101.0 required no compiler API adapter. All 258 controls and 43 driver tests passed on both. The comparison of 105 records, including two external library checks, matched after accounting for compiler and run identities, source roots and [five moved lines](../checker/dist/nightly-to-1.101.moves). Changes to the Unix socket poll descriptor initialization and the process status implementation preserve the same network and process operations.

**Only stable interfaces.** A Rust 1.101.0 library with a function pointer, a trait object, a guard with a destructor and an always-inlined helper was compiled with `--emit=mir,llvm-ir,obj`, debug information and optimization levels 0 and 3. The textual MIR identifies a drop on normal and unwind paths, but shows a pointer operand and a trait method without concrete callees. It has no per-call source positions or bodies for precompiled `Instant::now`. Its header explicitly warns that the format can change. At level 3 the helper call became an inlined scope. LLVM emitted indirect calls through the pointer and a loaded slot. The object had an undefined clock symbol and lost the separate drop glue symbol at level 3. Debug line tables included line zero. These outputs cannot recover every reviewed definition, original edge and position. Missing evidence would require extra unknowns.

**Source analysis without rustc.** Editor resolution is useful for hints. It does not establish which implementation, generated code and drop glue the actual compilation selected. In Rust 1.101.0, rust-analyzer can report a [missing procedural macro expander](https://github.com/rust-lang/rust/blob/1.101.0/src/tools/rust-analyzer/crates/hir-expand/src/proc_macro.rs#L286). Its [MIR lowering](https://github.com/rust-lang/rust/blob/1.101.0/src/tools/rust-analyzer/crates/hir-ty/src/mir/lower.rs#L852) explicitly rejects forms including `await` and inline assembly. An unresolved expansion can contain an entire contract or an effect. A source-only pass cannot replace the compiler-backed result.

**Other tools.** [Dylint](https://github.com/trailofbits/dylint#readme) manages drivers and caches by toolchain. [Marker](https://github.com/rust-marker/marker#readme) automates installation of its nightly dependency. [Miri](https://github.com/rust-lang/miri#readme) ships as a nightly rustup component. [Kani](https://github.com/model-checking/kani#readme) has a setup step and [selects compiler components](https://github.com/model-checking/kani/blob/main/rust-toolchain.toml). [Creusot](https://github.com/creusot-rs/creusot#readme) uses rustup and a separate installer. Those installation patterns cannot make rustc's private interfaces stable.

## Rehearse a release

Run **Check driver archive** from the Actions tab on the commit you want to test. The workflow saves the archive and checksum in the `bloodlust-driver` artifact. A retry uses the saved files. The manual run has read access and cannot publish a release.

To test that archive locally, copy both files to `checker/target` in a checkout of the same commit. Run `just driver-toolchains`, then `just driver-consumer existing`. This form skips the archive build and tests the saved files with a fresh minimal Rust installation.
