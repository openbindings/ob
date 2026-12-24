# Releasing the archives

[`release-archives.yml`](../.github/workflows/release-archives.yml) builds,
checks, signs and drafts an `ob` release. **It is switched off**, and
[RELEASING.md](../RELEASING.md) holds publication. This page says what it
does, how to rehearse it and what switching it on takes.

## What it does

A maintainer starts it by hand from an existing annotated tag, `vX.Y.Z`.

| Job | Work |
| --- | --- |
| gate | Refuses unless the typed version, `Cargo.toml` and the tag agree, the tagged commit is on `release/0.2`, the changelog entry is dated, the hold is lifted and CI passed for its push to that branch |
| build | Builds each of the six targets on its own runner and tests the archive with [`tools/distribution.py`](distribution.md) |
| assemble | Checks the archives against each other and writes one provenance file and one `SHA256SUMS` |
| sign | Waits for a reviewer, signs `SHA256SUMS`, checks the result and has GitHub attest the build |
| draft | Checks the files and the tag again, makes a draft release and compares its files |

The release page stays a draft until a maintainer publishes it. **Publish it
only after a run in which every required job finished green.** A failed upload
leaves an incomplete draft behind, and the next run refuses to make another
until a maintainer has deleted it. The two optional targets are left out if
they fail, and the release text names them.

The rehearsals against an earlier 0.2 build, `ob` 0.1.0 and Homebrew run in the
Distribution check on the pull request that sets the version, and that check
has to pass first.

## Files

- `ob-<version>-<target>.tar.gz`, or `.zip` on Windows
- `ob-<version>-provenance.json`: the source commit, the `Cargo.lock` digest,
  and the toolchain and digests of each target
- `SHA256SUMS`: the digest of every file above
- `SHA256SUMS.sig`: an SSH signature over `SHA256SUMS`

The signature shows that the holder of the release key signed these files. The
provenance file is covered by it and is the project's own statement. GitHub's
attestation is separate: it names the workflow and commit that built each file
and is checked with `gh attestation verify FILE --repo openbindings/ob`.

To check a download, take `release-signers` and the fingerprint from the
repository, not from the release page:

```sh
python3 -I tools/check-archive-signature.py ob-VERSION-TARGET.tar.gz \
  --manifest SHA256SUMS --signature SHA256SUMS.sig --allowed-signers release-signers \
  --identity ob-release --namespace ob-release --fingerprint SHA256:FINGERPRINT
```

## Rehearse the signing

```sh
python3 -B tools/rehearse_signing.py
```

It needs `ssh-keygen` from OpenSSH 8.1 or later and nothing else. It makes two
keys, signs dummy archives with the commands the workflow uses, and requires
the damaged, missing, wrongly signed and wrongly versioned ones to be refused.
The keys and files are removed at the end. The rehearsal key signs for another
identity and purpose, so its signature never passes as a release.

It does not cover GitHub's attestation, the artifact transfers between jobs or
the draft release. Those run on GitHub only.

## Switching it on

Do this only with explicit authorization for one release. Make all the file
changes together: tests in `tools/test_release.py` fail while only some of the
switches are on or `release-signers` is missing. GitHub runs the workflow file
of the tag, so the changes have to land before the tag is made.

In `release-archives.yml`:

1. `SWITCH 1`, job `gate`: remove `if: ${{ false }}`.
2. `SWITCH 2`, job `sign`: change `id-token: none` and `attestations: none` to
   `write`.
3. `SWITCH 3`, job `draft`: change `contents: read` to `contents: write`.
4. `SWITCH 4`, at the top: set `SIGNER_FINGERPRINT` to the key's fingerprint.

In the repository:

5. `RELEASING.md`: remove the sentence that says publication is disabled.
6. `release-signers`: add this file with the one line
   `ob-release namespaces="ob-release" ssh-ed25519 PUBLIC-KEY`.

In the GitHub settings, before the first run:

7. Create the environment `release` with a required reviewer, limited to tags
   `v*`. GitHub creates a missing environment without any protection.
8. Store the private key in that environment as `OB_RELEASE_SIGNING_KEY`.
9. Turn on immutable releases, and protect `v*` tags.

`publish = false` in `Cargo.toml` stays. It keeps `ob` off crates.io and does
not concern the archives.

## If a release is bad

**Still a draft.** Delete the draft. Nobody outside has seen it. Fix the
fault, date a new version and make a new tag. The attestation of the abandoned
build stays in the public log and does no harm.

**Published.** Never replace a file or move the tag. People may have
downloaded them, and an immutable release forbids both. Do this instead:

1. Say so first. Edit the release text to name the fault, who is affected and
   the version to use. Text stays editable. Mark the release as a prerelease,
   so that GitHub stops offering it as the latest.
2. Point Homebrew back. Revert the tap to the last good version. People who
   already have the bad one keep it until a higher version appears, so this
   protects new installations only.
3. Publish the fix under the next patch number, through the same workflow. This
   is what reaches people who upgrade.
4. Record the fault in `CHANGELOG.md` under the new version. The entry of the
   bad version stays as it is.

Delete a published release only if the files themselves do harm, such as a
leaked secret or a compromised build. Downloads then stop. Copies already made
remain, and an immutable release's tag name can never be used again.

**For a person who has the bad version.** Install the earlier archive beside it
and switch back. `ob` 0.2 leaves 0.1 projects and settings unchanged, so for the
first release the way back is 0.1.0, as
[migrating from 0.1](migrating-from-0.1.md) describes.

**If the signing key leaks.** Remove it from the `release` environment, make a
new key, replace `release-signers` and `SIGNER_FINGERPRINT`, and publish a new
version. Say in the release text which key is void and from which date.
Signatures alone cannot show whether a file was signed before the leak, but
GitHub's attestation still ties each file to its build.
