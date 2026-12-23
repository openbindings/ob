# Releasing ob

**Publication is currently disabled.** The maintained Rust CLI implements its
command surface. Its built-in kinds for Swagger 2.0 and for OpenAPI 3.0, 3.1
and 3.2 are previews. No Rust release has been made.
Merging source into `release/0.2` does not authorize publishing a package,
creating a release tag, updating Homebrew, or replacing an installed binary.

`Cargo.toml` keeps `publish = false`. The active tree has no release workflow
or GoReleaser configuration. The historical GitHub Release workflow is disabled
at the repository level as well, so a new tag does not silently resume
automatic publication. Existing release tags and assets remain
unchanged. The distribution check workflow stages, installs and rolls back
archives on each runner and keeps every file there.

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
   distribution channels. The rehearsal covers staging, checksums and
   installation locally, and it signs nothing. Do not reactivate the Go
   publishing job as a Rust release mechanism.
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
