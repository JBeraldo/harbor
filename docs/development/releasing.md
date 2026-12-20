# Releasing Harbor

[Documentation home](../README.md)

Release builds run on version tags, not on each commit. Ordinary pushes and pull requests continue to run CI. The release workflow builds a Linux x86-64 AppImage and its SHA-256 checksum, uploads both as workflow artifacts, and creates a draft GitHub release marked as a prerelease.

1. Prepare a pull request with the desired version in both `crates/harbor-core/Cargo.toml` and `crates/harbor-gpui/Cargo.toml`. Update `Cargo.lock` and the release notes. Use matching versions, such as `0.1.0` or `0.1.1-beta.1`.
2. Review and merge the pull request after CI passes. Check CI on the resulting merge commit too.
3. Create and push the matching tag on that merge commit. For the first beta, use `v0.1.0`. A tag such as `v0.1.1-beta.1` requires the Cargo version `0.1.1-beta.1`.

   ```sh
   git checkout master
   git pull --ff-only origin master
   git tag v0.1.0
   git push origin v0.1.0
   ```

4. Check the **Build Linux release** workflow and download the draft release's AppImage and `SHA256SUMS`. The workflow checks that the tag matches both Cargo package versions before building.
5. Verify the checksum with `sha256sum -c SHA256SUMS` from the directory containing both files. Test the AppImage on a clean Linux x86-64 system with Wayland, using the [beta release checklist](../beta-release.md). Review the generated notes, add known limitations and publish the draft when ready. For a stable release, clear the prerelease flag before publishing.

To rebuild an existing tag, run **Build Linux release** manually and supply the tag. An existing release for that tag prevents the workflow from creating another one. Review and manage the existing draft before retrying, or use the workflow artifacts from the new run.

GitHub supplies source archives for the tag. Keep the tag fixed after creating a release so the source and binaries remain traceable to the same commit.
