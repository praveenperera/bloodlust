# Releasing

`bloodlust-macros`, `bloodlust` and `bloodlust-checker` are released together with one version. A tag such as `v0.2.0` starts [`release.yml`](../.github/workflows/release.yml). It runs all acceptance recipes on the tagged commit and then publishes to crates.io without a stored token.

## Every release

1. Set the version in `[workspace.package]` and in the `bloodlust-macros` dependency of [`Cargo.toml`](../Cargo.toml), and in [`checker/Cargo.toml`](../checker/Cargo.toml). When the minor version changes, also update the dependency in the [README](../README.md#install).
2. Refresh the lockfiles.

   ```sh
   for workspace in . checker fixtures measure; do
     cargo update --workspace --manifest-path "$workspace/Cargo.toml"
   done
   ```

3. Add an entry to [`CHANGELOG.md`](../CHANGELOG.md), then check everything.

   ```sh
   just release-check v0.2.0
   just accept
   ```

4. Run the [Steps accounting proofs](steps.md#verify-the-accounting) with Kani 0.68.0 and its bundled CBMC 6.11.0. Run the [bound checks](../checker/tests/bounds/README.md) with the same tools and Lean 4.37.1. CI runs both on each release tag.

   ```sh
   just prove-steps
   just prove-bounds
   ```

5. Commit, push `master` and wait until CI passes.
6. Tag that commit.

   ```sh
   git tag v0.2.0
   git push origin v0.2.0
   ```

If a release stops halfway, run the failed jobs again. Versions that crates.io already has are skipped. A published version can never be replaced, so fix a wrong one with a new version.

## First release

crates.io accepts a trusted publisher only for a crate that exists. The first version is therefore published by hand, once.

1. On GitHub, create the environment `crates-io` in the settings of the repository. Allow only tags that match `v*` to use it.
2. On crates.io, create an API token that expires soon, with the scope `publish-new` and the crate pattern `bloodlust*`.
3. Publish from a clean checkout of a `master` commit that passed CI. `cargo login` asks for the token. `bloodlust` needs its macro to be published first.

   ```sh
   cargo login
   cargo publish -p bloodlust-macros --locked
   cargo publish -p bloodlust --locked
   cargo publish --manifest-path checker/Cargo.toml --locked
   cargo logout
   ```

4. Revoke the token on crates.io.
5. Add a trusted publisher to each of the three crates, under Settings, Trusted Publishing. The fields are the same for all.

   | Field | Value |
   |---|---|
   | Publisher | GitHub |
   | Repository owner | `praveenperera` |
   | Repository name | `bloodlust` |
   | Workflow filename | `release.yml` |
   | Environment | `crates-io` |

6. Tag the published commit as `v0.1.0` and push the tag. The run finds all three versions on crates.io and publishes nothing.
7. When a later release was published by the workflow, turn on "Require trusted publishing" for each crate, so that tokens no longer work.
