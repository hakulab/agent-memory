# Releasing

Follow devkit's [release guide] for the shared tag and publication rules. This page records the workspace layout, versioning, changelog drafting, tag publishing, and release gates specific to `agent-memory`.

## Workspace and Release Assets

`agent-memory` follows [Semantic Versioning]. `[workspace.package].version` in the root `Cargo.toml` is the canonical version, inherited by `crates/agent-memory/Cargo.toml` and read by `flake.nix`, and mirrored in the native plugin manifests (`package.json` and `.claude-plugin/plugin.json`). Workspace crates set `publish = false` and are not published to crates.io.

Each release archive (`agent-memory-<target>.tar.gz`) bundles the `agent-memory` binary alongside `LICENSE`, `THIRD-PARTY-NOTICES`, and `skills/`. The release workflow builds Unix targets (`x86_64-unknown-linux-gnu` and `aarch64-apple-darwin`), attaches a `.sha256` sidecar per archive, and signs each archive with a GitHub build provenance attestation.

## Prepare a Release

1. Update `[workspace.package].version` in `Cargo.toml`, update `version` in `package.json` and `.claude-plugin/plugin.json`, and refresh `Cargo.lock`:

   ```bash
   cargo update --workspace
   ```

2. Draft the `CHANGELOG.md` entry from merged pull requests with devkit's changelog generator:

   ```bash
   nix run github:hakulab/devkit/v8#changelog -- vX.Y.Z
   ```

3. Merge the release preparation PR into `main` and wait for `.github/workflows/ci.yml` to pass on that commit.

## Publish a Tag

Push an annotated or lightweight tag matching `v<version>` on the verified `main` commit (any tag containing `-`, such as `v0.1.0-alpha.1`, publishes as a GitHub prerelease):

```bash
git tag vX.Y.Z
git push origin vX.Y.Z
```

The [Release workflow] runs these stages in order:

1. **Tagged CI gate (`tagged-ci`)**: waits for a successful `ci.yml` run on the tagged commit via `hakulab/devkit/.github/actions/tagged-ci@v8`.
2. **Release builds (`build`)**: compiles `agent-memory` for `x86_64-unknown-linux-gnu` and `aarch64-apple-darwin`, generates `THIRD-PARTY-NOTICES` with `cargo-about` using `about.toml` and `licenses/about.hbs`, and packages `agent-memory-<target>.tar.gz` with its `.sha256` sidecar.
3. **Nix cache pin (`nix`)**: runs `hakulab/devkit/.github/workflows/nix-cache.yml@v8` to build and pin `packages.default` in the `cache.hakula.xyz` Nix binary cache on `x86_64-linux` and `aarch64-darwin`.
4. **GitHub Release (`publish`)**: attests both `.tar.gz` archives with `actions/attest@v4` and publishes the GitHub Release and notes from `CHANGELOG.md` via `hakulab/devkit/.github/actions/publish-release@v8`.

## Verify and Recover

After the workflow finishes, verify the release:

- Check that all four release assets (two `.tar.gz` archives and two `.sha256` sidecars) are attached.

- Verify the build provenance attestation on an archive:

  ```bash
  gh attestation verify <archive> --repo hakulab/agent-memory
  ```

- Confirm the released flake prints the new version:

  ```bash
  nix run github:hakulab/agent-memory/vX.Y.Z -- --version
  ```

If recovery or note updates are needed:

- **Republish release notes**: update `CHANGELOG.md` on `main` and dispatch `.github/workflows/release.yml` with the `notes` input set to the tag (`vX.Y.Z`).
- **Recover a failed tag run**: if `tagged-ci` failed because CI had not passed on the tagged commit, rerun `ci.yml` on that commit and then rerun the failed release jobs. Any source change requires a new version tag.

[release guide]: https://github.com/hakulab/devkit/blob/v8/docs/releasing.md
[Release workflow]: .github/workflows/release.yml
[Semantic Versioning]: https://semver.org/spec/v2.0.0.html
