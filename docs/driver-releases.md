# Binary releases of the checker

A prebuilt driver matched to your stable release uses the private compiler interfaces in that release. It needs the same commit, host and reviewed standard library. Its archive contains no compiler.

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
bash checker/dist/compare.sh 62 checker/dist/nightly-to-1.101.moves \
    "$old_reports" "$old_library" "$old_project" \
    "$new_reports" "$new_library" "$new_project"
```

Supply the expected number of records, both absolute `rust-src` library directories and both absolute project roots. Each row in the moves file gives a library path, the old line and the new line separated by spaces. Start with an empty file on a new release. Review each move in context. The tool requires the two lines to have identical text. It compares complete records including duplicates, except for run and compiler IDs, installation paths, project roots and those reviewed moves. Check the compiler IDs against the release manifest separately. A changed finding, unknown, graph size, column or witness still fails the comparison.

## Match the project

The command asks the project's `rustc` for its release, full commit and host. A rustup proxy on `PATH` respects the project's toolchain file. The command uses the Cargo and standard library of that installation. It requires the file `bloodlust-driver-<commit>` beside the command or on `PATH` and verifies its digest. Install the whole archive to switch between supported projects without reinstalling the checker. A local build from source has an unversioned driver for its build compiler only.

The primary release in the registry is the default for development in an explicitly selected `BLOODLUST_PIN_HOME`. The other reviewed releases are listed in `additional`. Leave this override unset to use normal project selection.
