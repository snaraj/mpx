# Choose when MPX changes

The player never polls for code. Leave the channel unset or choose `manual` to keep using the installed version. Use the [download guide](release.md) for a standalone upgrade. Back up the catalog and media before changing a server. Changing a player does not upgrade its server.

## Release operator

On a trusted Apple Silicon builder use the [delivery environment](ci.md), a clean checkout of the signed and tested topic tip, a separate trusted SSH signer policy and a locally verified main merge. Run this step only after review, delivery, and post-merge checks pass. Do not execute a remote checkout or put operator credentials on a runner. Set `MPX_VERSION` to the [application version](../src/version.rs) without a leading `v` and `ALPHA_NUMBER` to the next unused alpha number for that version.

```sh
export MPX_UPDATE_CHANNEL=alpha
export MPX_TAG="v${MPX_VERSION:?}-alpha.${ALPHA_NUMBER:?}"
export MPX_HEAD="$(git rev-parse HEAD)"
export MPX_MERGE="$(git rev-parse refs/remotes/origin/main)"
export MPX_EXTRAS="$PWD/.local/release-extras"
make merge-candidate
```

Set `MPX_SIGNERS` to the absolute trusted signer file beforehand. For the full release, start with an empty private extras directory containing only the verified ARM64 image archive named `MPX-<tag>-linux-arm64.tar`. The builder replays the GUI against approved test media and adds an offline guide with fresh screenshots and video. Omit `MPX_EXTRAS` for a player and charts only. Reject stale renders and stale images. Each run needs fresh outputs. Check the file list, notes, tag and digest using [release verification](release.md). Sign the annotated tag over the merge with the exact reviewed revision, PR number and checksum digest. Retain the tag independently. Publishing is a distinct, private operation.

For a local nightly, use `nightly` and a matching tag in the form `v<VERSION>-nightly.<NUMBER>` from the same application version. Allocate a new serial per build. This selects the candidate type and does not install a timer or grant permission to publish nightlies. Never repurpose an alpha tag.

## Opt in on a trusted operator machine

Use the same signed checkout, merge, trusted policy, tag and channel. Ensure the signed annotated tag and verified candidate directory are present. The selector rejects stale main references and mismatched channels.

- **Mac** — Set `MPX_MAC_PREFIX` to an absolute, dedicated, owner-only directory (mode 0700). Run `make update-mac` and reopen the MPX.app link there. The previous build stays alongside it. A configured MPX.app is never replaced. Choose an earlier verified build directly to roll back.
- **Server** — Follow the [operator guide](cluster.md) for transport, storage and rollback. Set `MPX_PREVIOUS` to the full revision of the previously approved pin. Run `make update-server` only with a recent recovery proof. It validates the signed pin, checks ancestry and previous image, verifies image staging and applies through the existing restricted operator. Keep the operator pointed at the selected revision after a successful rollout. Stop competing reconciliation before any rollback. Never substitute a moving image tag.
- **Disable** — Set `MPX_UPDATE_CHANNEL=manual` or remove the invocation from your scheduler. The selected app and the last deployed pin remain active. Reconciliation of that pin is separate from selecting a new release.

## Publish a verified private alpha

Use the same environment as the full build. Set `MPX_PRIVATE_REPO` to your exact private repository name in owner/mpx form. Use an already authenticated GitHub CLI and the same push remote. After review, merge verification and signing, push the annotated alpha tag through the existing protected tag workflow. Do not install a checkout hook or expose a build runner.

Run `make publish-preview` from the trusted checkout as the next step of that local workflow. It requires a v0 alpha tag, a private non-fork repository, administrator access, the exact main revision and a matching remote signed tag object. It regenerates the notes, uploads only the eight verified files to a draft, downloads every file and compares every byte before publishing as a prerelease. It repeats the comparison on the published release. Manual selection is inert. Nightly and stable publication are refused.

If interrupted, preserve the candidate directory, Git tag and receipts. Rerun the same command with the same selection. A matching draft can finish, and an already published prerelease is verified again. A partial upload, changed note, moved tag, unexpected file or mismatch stops publication. Inspect inconsistent drafts separately. The workflow never removes or overwrites existing assets.
