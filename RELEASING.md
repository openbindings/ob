# Releasing ob

**Publication is currently disabled.** The maintained Rust CLI implements its
command surface. Its built-in kinds for Swagger 2.0 and for OpenAPI 3.0, 3.1
and 3.2 are previews. No Rust release has been made.
Merging source into `release/0.2` does not authorize publishing a package,
creating a release tag, updating Homebrew, or replacing an installed binary.

`Cargo.toml` keeps `publish = false`. The one release workflow,
`release-archives.yml`, is switched off in several independent ways, holds no
key and has no permission to write a release.
[Releasing the archives](docs/releasing-archives.md) describes it and what
switching it on takes. The distribution check workflow stages, installs and
rolls back archives on each runner and keeps every file there.

The Go release workflow is gone from this branch. Commits of this branch before
`9d38e71` and the tag `v0.1.0` still contain it, and its file asks to start on
any `v*` tag. GitHub lists it as deleted, and nobody has shown that this stops
it. Do not push a `v*` tag that names such a commit. Existing release tags and assets remain unchanged.

## Before the first Rust release

1. Implement and qualify the operational profile the release will advertise,
   with actual SDK and binding-kind integrations tested as consumers.
2. Qualify the distributed binaries on native runners with the
   [distribution rehearsal](docs/distribution.md). Readiness requires macOS
   arm64, Windows x86_64, and Linux GNU x86_64 and arm64. macOS x86_64 and
   Windows arm64 are included when they qualify, and they cannot block
   readiness alone. Repeat the rehearsal on the final pins.
3. Review and implement Rust binary packaging, installation/upgrade behavior,
   checksums, signatures, build provenance, license notices, and the intended
   distribution channels. The distribution rehearsal covers staging, checksums
   and installation, and `tools/rehearse_signing.py` covers signing and
   checking with throwaway keys. Do not reactivate the Go publishing job as a
   Rust release mechanism.
4. Update capability documentation and the changelog, and obtain explicit
   maintainer authorization for publication. Remove the publication hold only
   as part of that reviewed release work.

## Versioning and history

Versions follow semantic versioning. Before 1.0, minor releases may introduce
breaking changes; patches are for compatible fixes. Record breaking changes
under **Changed** or **Removed** in `CHANGELOG.md`. Development accumulates
under `## X.Y.Z (working draft)` on the declared integration branch. A release
entry becomes `## X.Y.Z — YYYY-MM-DD` when its annotated release tag is cut.
Released entries remain immutable.

The build's current preview version is declared in `Cargo.toml` and printed by
`ob --version`, with the OpenBindings release and revision the build applies.
CLI package versions do not by themselves assert specification support.
