# Private preview delivery

The preview is a testable subset of MPX. Attaching files to a release, verifying the player, and proving a live deployment are separate steps. Never include the operator's installed app, development ZIP, catalog, staging archive, private settings, diagnostic logs or personal media in the release.

## Build on a trusted Mac

Use a clean, locally reviewed revision and the prerequisites in [CI](ci.md). Configure the private delivery environment there. Set `MPX_HEAD` to the full signed source revision and `MPX_BASE` to its reviewed base. Run the following in the repository root.

```sh
unset MPX_NATIVE_INDEX MPX_NATIVE_TRANSPORT MPX_NATIVE_NOTES MPX_NATIVE_IMPORT
make candidate ALPHA_NUMBER=1
```

The workflow runs the source, chart, graphical, restore and isolated ARM64 checks before packaging. It uses the local operator connection. No hosted runner, registry upload, remote trigger or deployment is required. The script reads a fresh Git archive and creates a separate Mac app with its own bundle identifier. The application version matches the server protocol. The tag adds a SemVer prerelease suffix. Increase the number for every published preview of that version.

The output directory is `.local/v<VERSION>-alpha.<NUMBER>-<FIRST_12_COMMIT_DIGITS>`. Existing candidates are never overwritten. Save the printed SHA256SUMS digest independently as EXPECTED. Verify again on the same Mac architecture with the same revision checked out.

```sh
python3 -IB tools/distribute.py "$MPX_HEAD" --number "$ALPHA_NUMBER" --verify "$CANDIDATE" --expected "$EXPECTED"
(cd "$CANDIDATE" && shasum -a 256 -c SHA256SUMS)
```

The release contains a local Mac build, a standalone HTML player, two Helm packages, a revision manifest and checksums. The verifier checks archive paths, app contents and identity, the local signature, portable bytes against source and both charts against the reviewed manifests. It does not execute a downloaded binary. A matching checksum file alone cannot authenticate a download. Keep an independently verified digest and compare the source tree with the approved PR before publication. The Mac signature is ad hoc. There is no notarization or developer identity attestation.

## Publish and verify

Use only the private repository and an owner-authorized prerelease. Check there is no previous tag with this name. Target the approved merge whose Git tree matches the signed head. Record the exact source revision, merge commit, checks and platform limitations. Include only the six verified files. Download the attached files again into a fresh private directory and repeat verification. Do not reuse a published tag or overwrite assets.

Keep optional [Android](android.md) builds separate until built, signed and tested on a device. The [ARM64 service](container.md) remains in private staging. A chart does not include a container image or generate storage credentials.

## Alpha acceptance

| Area | Evidence required before calling the full alpha complete |
| --- | --- |
| Collection | Reconcile a read-only source, count unsupported or missing items, browse real metadata, artwork, lyrics and artist notes and verify edits stay in scope. |
| Playback | Compare compatible album and queue boundaries against reference PCM through the graphical player, including high rates, interruptions and offline replay. Report hardware separately. |
| Devices | Use a physical phone with a listener-scoped connection, transfer playing and paused sessions in both directions, disconnect and recover. A resized desktop browser cannot establish this. |
| Offline | Save a versioned album or playlist, restart disconnected, play in order with duplicates, edit and remove local copies, then verify the source digest and synchronized list. |
| Import | Observe a new authorized source addition, verify the copy and publish a scan. Repeat after loss of the share. Recheck original bytes and resolve conflicts without overwriting. |
| Operations | Verify the live controller, enforce a single writer, repair drift, perform a controlled rollback and rehearse a restore with independent media and catalog checks. See [Flux](flux.md) and [recovery](recovery.md). |
| Distribution | Check the reviewed merge, tag, release notes, downloaded artifact bytes, supported operating systems and real installation. Keep unknown or skipped checks visible. |

A keyboard-only walkthrough, screen reader checks and independent listening tests are still required to assess usability and hardware quality. Keep known limits visible to testers.
