# Releasing

`bloodlust-macros`, `bloodlust` and `bloodlust-checker` are released together with one version. A tag such as `v0.2.0` starts [`release.yml`](../.github/workflows/release.yml). It runs all acceptance recipes on the tagged commit and then publishes to crates.io without a stored token.

## Every release

1. Set the version in `[workspace.package]` and in the `bloodlust-macros` dependency of [`Cargo.toml`](../Cargo.toml), and in [`checker/Cargo.toml`](../checker/Cargo.toml). When the minor version changes, also update the dependency in the [README](../README.md#install).
   If the runtime sources changed, review the guard implementation and update the source hashes in [`runtime.rs`](../checker/src/driver/runtime.rs). The driver test `reviewed_runtime_sources_match_the_library` lists each changed file and its new hash.
2. Refresh the lockfiles.

   ```sh
   for workspace in . checker fixtures measure; do
     cargo update --workspace --manifest-path "$workspace/Cargo.toml"
   done
   ```

3. Update the [skill for agents](../skills/bloodlust/SKILL.md) to the new version. Read its guides against the changelog, because a changed limit or a new feature can make a sentence wrong. Set the version in `SKILL.md`, the installation command and links in [`checking.md`](../skills/bloodlust/references/checking.md), and the tag in the [README](../README.md#skill-for-coding-agents), which is `v0.2.0` in this example. A sentence about an older version has to say `before`, `since` or `also covers` in front of the number. `just skill` names what still has another version, and runs every example.
4. Add an entry to [`CHANGELOG.md`](../CHANGELOG.md), then check everything.

   ```sh
   just release-check v0.2.0
   just accept
   just prove
   ```

   `just prove` needs [three provers](verification.md#run-the-proofs) that nothing else needs. A release needs its result, so do not skip it.

5. Commit, push `master` and wait until the workflows CI and Proofs pass.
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
3. Publish from a clean checkout of a `master` commit that passed CI and Proofs. `cargo login` asks for the token. `bloodlust` needs its macro to be published first.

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
