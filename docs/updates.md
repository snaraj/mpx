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

  If the updater stops before selecting the new app, the previous link still
  works. Rerun the same verified update. A complete build appears in its final
  directory in one step. A retry checks its signature and contents before
  reusing it. An interrupted run can leave private temporary files.

  If a previous installer left an empty build directory or an installed copy
  has changed, the updater refuses to replace it. Keep the original directory
  for recovery and use a fresh private installation directory for the retry.

- **Server** — Follow the [operator guide](cluster.md) for transport, storage and rollback. Set `MPX_PREVIOUS` to the full revision of the previously approved pin. Run `make update-server` only with a recent recovery proof. It validates the signed pin, checks ancestry and previous image, verifies image staging and applies through the existing restricted operator. Keep the operator pointed at the selected revision after a successful rollout. Stop competing reconciliation before any rollback. Never substitute a moving image tag.
- **Disable** — Set `MPX_UPDATE_CHANNEL=manual` or remove the invocation from your scheduler. The selected app and the last deployed pin remain active. Reconciliation of that pin is separate from selecting a new release.

## Follow a local release channel

For each approved merge, a trusted local delivery job can select the tag,
reviewed revision and merge from Git. Keep the reviewed topic checked out
and the merge available locally at `refs/remotes/origin/main`. The job needs
the same signer policy, staged files and installation settings as a fixed
update. It never fetches, checks out a branch, builds a release or installs
a scheduler. A repository webhook must never launch it.

Preview either target without installing an app or contacting the cluster.
Set `MPX_PREVIOUS` to the currently approved server pin for the second example.

```sh
python3 -IB tools/updates.py mac --channel alpha --follow --plan
python3 -IB tools/updates.py server --channel alpha --follow --plan --previous "${MPX_PREVIOUS:?}"
```

Use `nightly` for a local nightly channel. Each channel must have exactly
one matching release at the local main tip. Missing, conflicting, lightweight
or untrusted tags stop selection. The release must authenticate the exact
reviewed topic, merge and checksum digest. The selector checks the refs
again after verifying the update. To stay on a fixed selection, omit
`--follow` and pass `--tag`, `--revision` and `--merge` together. To stay on
the installed version regardless of main, use the default manual mode.

The JSON plan identifies the target, tag, revision, merge and signed
SHA256SUMS digest. Mac planning verifies a private copy of the candidate.
Server planning verifies the signed pin and source, chart render and
predecessor ancestry. It reports the expected previous image and new pin.
It leaves the image cache, staged archive, live deployment and playback
checks to the operator. A plan cannot authorize a later installation.

When the existing delivery and recovery checks pass, run the command again
without `--plan`. For the Mac add `--prefix "${MPX_MAC_PREFIX:?}"`. Each run
selects and verifies the current local release afresh. Use the fixed inputs
from the plan if the job must stop on a newer merge. The server still needs
a staged image or a verified cache hit and refuses a divergent live image.
Its single replica restarts on replacement. Keep activation out of active
listening windows and use only planning when idle state is unknown.
Keep just one workload writer and never apply through this operator while
Flux manages the workload. Verify the running version and playback after
activation and retain the preceding pin and image for rollback.

## Publish a verified private alpha

Local selection and `--plan` work without a publication. Check the
[private destination requirements](release.md#publish-and-verify) before
pushing any tag. A public source repository cannot receive a new preview.

Use the same environment as the full build. Set `MPX_PRIVATE_REPO` to your exact private repository name in owner/mpx form. Use an already authenticated GitHub CLI and the same push remote. After review, merge verification and signing, push the annotated alpha tag through the existing protected tag workflow. Do not install a checkout hook or expose a build runner.

Run `make publish-preview` from the trusted checkout as the next step of that local workflow. It requires a v0 alpha tag, a private non-fork repository, administrator access, the exact main revision and a matching remote signed tag object. It regenerates the notes, uploads only the eight verified files to a draft, downloads every file and compares every byte before publishing as a prerelease. It repeats the comparison on the published release. Manual selection is inert. Nightly and stable publication are refused.

If interrupted, preserve the candidate directory, Git tag and receipts. Rerun the same command with the same selection. A matching draft can finish, and an already published prerelease is verified again. A partial upload, changed note, moved tag, unexpected file or mismatch stops publication. Inspect inconsistent drafts separately. The workflow never removes or overwrites existing assets.
