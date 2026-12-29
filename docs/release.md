# Private preview delivery

The preview is a testable subset of MPX. Attaching files to a release, verifying the player, and proving a live deployment are separate steps. Never include the operator's installed app, development ZIP, catalog, staging directory, source tar, private settings, diagnostic logs or personal media in the release.

Public downloads document earlier builds. Use the guide and verifier from
the matching revision. An old tag, an asset listing or a prerelease badge
does not authorize a new upload.

A **local candidate** stays in the private build directory. Retain the
checksum receipt and test results separately from its files. If there is no
authorized private destination, finish local verification and stop.
Record the result as local qualification only.

## Build on a trusted Mac

For each approved release merge, include a fresh **Apple Silicon Mac ZIP** built from the exact signed source. Keep the configured app installed separately. Use a clean Apple Silicon checkout and the prerequisites in [CI](ci.md). Configure the private delivery environment there. Set `MPX_HEAD` to the full signed source revision, `MPX_BASE` to its reviewed base and `ALPHA_NUMBER` to the next unused number for this version. Run the following in the repository root.

```sh
unset MPX_NATIVE_INDEX MPX_NATIVE_TRANSPORT MPX_NATIVE_NOTES MPX_NATIVE_IMPORT
make candidate ALPHA_NUMBER="$ALPHA_NUMBER"
```

The workflow runs the source, chart, graphical, restore and isolated ARM64 checks before packaging. It uses the local operator connection. No hosted runner, registry upload, remote trigger or deployment is required. The script reads a fresh Git archive and creates a separate Mac app with its own bundle identifier. The application version matches the server protocol. The tag adds a SemVer prerelease suffix. Increase the number for every published preview of that version.

The output directory is `.local/v<VERSION>-alpha.<NUMBER>-<FIRST_12_COMMIT_DIGITS>`. Existing candidates are never overwritten. Set `CANDIDATE` to that directory. Save the printed SHA256SUMS digest independently as `EXPECTED`. Verify again on the same Mac architecture with the same revision checked out.

```sh
python3 -IB tools/distribute.py "$MPX_HEAD" --number "$ALPHA_NUMBER" --verify "$CANDIDATE" --expected "$EXPECTED"
(cd "$CANDIDATE" && shasum -a 256 -c SHA256SUMS)
```

For a reproducibility check, repeat the build in a second clean checkout
using the same revision, preview number, architecture, SDK and tool versions.
Compare both checksum lists and verify each build against the first digest.
The Mac ZIP uses a fixed date of 1 January 1980 for every entry. Use
`release.json` to identify the build. The archive date has no bearing on
the signature or the age of the release.

## Optional Linux image and illustrated guide

The default build keeps six files. For an authorized eight-file release, run the same delivery checks and use this packaging command **instead of** creating the six-file candidate. Set `EXTRAS` to a dedicated real directory with exactly two regular, unlinked files. Include the leading `v` in the tag, using the current [application version](../src/version.rs) and the allocated preview number.

```sh
python3 -IB tools/distribute.py "$MPX_HEAD" --number "$ALPHA_NUMBER" --extras "$EXTRAS"
```

- `MPX-<TAG>-linux-arm64.tar` is the unchanged, previously verified OCI archive (up to 40 MiB). The **Linux ARM64 server and CLI** are in the image. The packager checks the complete tar SHA-256 against `archive` in the reviewed revision's `deploy/library.json`. Release notes identify the pin's image source separately. This does not rebuild the image or establish deployment.
- `MPX-<TAG>-guide.zip` is the **illustrated guide**. Unzip locally and open `index.html` or the Markdown guide. Keep all files at the ZIP root with simple ASCII names. Include UTF-8 `.html` or `.md` documents (up to 1 MiB each), static `.png` screenshots (up to 16 MiB each) and optionally one `walkthrough.webm`. Use stored or deflated entries without comments, extra fields or links to external content. Limit the ZIP to 128 files and 96 MiB both compressed and expanded. Review text, screenshots and the entire recording for private content. The WebM check covers the EBML signature only.

Pass `--extras` only when building. Verification and notes detect the pair automatically and reject incomplete sets. Keep all other staging materials private.

### Refresh the illustrated guide

On every interface change, replay the affected tasks in a clean checkout.
Use the [integration prerequisites](ci.md#separate-player-integration).
From the project root, copy the approved demo folders into a new, real
`.local/demo` directory. Keep all eight synthetic tracks and six `cover.jpg`
files in their original folders. If the set is unavailable or its digest
differs, stop and recover the reviewed fixtures. Never substitute personal
media, regenerate the set or reuse a browser profile.

```sh
out="$(mktemp -d "$(pwd -P)/.local/guide.XXXXXX")"
python3 -IB tools/guide.py "$out" "$(git rev-parse HEAD)" --review
```

Unzip the local review copy. In `capture-index.md`, follow each image,
poster and recording to its step in `index.html`. Check the controls,
order, captions and final state at wide and narrow widths. Watch the full
silent tour. The index checks file coverage, not what is visible.

Update [capture steps](../tools/guide.cjs), [guide text](guide.html),
[listener instructions](project.md) and the [README illustration](track-options.svg)
together in the same PR. Rerun on the final revision. Record the revision
and screens checked. Keep generated media local. Older guides stay with
their tags. Never publish a review ZIP.

## Choose a download

- **Mac** — `MPX-<TAG>-macOS-arm64.zip` contains a separate [local app](macos.md#start-without-private-configuration) for macOS 13+ on Apple Silicon. Unzip into its own folder, open MPX.app and choose your music folder. It has an ad hoc signature and no notarization or developer identity attestation. macOS may block it.
- **Browser** — open `MPX-<TAG>-portable.html` in a browser that runs JavaScript from local files. Choose your own files. File previews may be static. Codec, folder and [offline storage support](portable.md) vary.
- **Operators** — `mpx-<CHART_VERSION>.tgz` packages the service chart. `mpx-storage-<STORAGE_CHART_VERSION>.tgz` packages optional storage claims. Supply the image and private configuration separately.
- **Verification** — `release.json` identifies the source, version, build and platform. Compare `shasum -a 256 SHA256SUMS` against an independently trusted digest before checking all five or seven listed files. The verifier checks archive paths, app identity, architecture, local signature, portable bytes and both charts against source without executing the downloaded binary.

## Prepare the merge notes

Keep the signed source checked out. Once the merge object is available locally, set `MERGE_SHA` to its full commit ID and `NOTES` to a new file such as `.local/alpha-5.md` outside the candidate. Run the following before preparing the release.

```sh
python3 -IB tools/distribute.py "$MPX_HEAD" --number "$ALPHA_NUMBER" \
  --verify "$CANDIDATE" --expected "$EXPECTED" --notes "$NOTES" --merge "$MERGE_SHA"
```

This repeats verification and requires a two-parent merge with the signed source as its second parent and the exact same tree. It creates the notes exclusively. The first heading supplies the title. Keep any additional summary separate. The private publisher compares the draft against the generated notes, including the download table, checksum and commit IDs. Keep the notes outside the candidate. These local commands do not create tags, publish, install the app or tell you which version is running.

For local nightly candidates use `python3 -IB tools/distribute.py "$MPX_HEAD" --channel nightly --number "$N"` and include the same channel on verification. The tag is `v<VERSION>-nightly.<N>`. Alpha remains the default. The neutral app has a separate build sequence per application version. Its first build component spans 100–199 for nightly and 200–299 for alpha. The remaining components encode the last four digits of the number in pairs. For example, alpha.5 uses `200.0.5`. Only the disposable archive copy of the plist changes. Verify older candidates with the verifier at their original source revision.

## Publish and verify

Before pushing a tag or creating a draft, confirm owner authorization and
check the exact push destination. Require both `private: true` and
`visibility: private` in the repository metadata. **Stop** on a public,
unknown or inconsistent result. Keep the package offline. Never change
visibility, reuse a published tag or replace old files to proceed.

The six-file package qualifies locally. The [private alpha publisher](updates.md#publish-a-verified-private-alpha)
requires all eight files, including the verified image and guide. The
image source must be the sole parent of the signed revision that changes
only the deployment pin. Check the archive digest and chart render
against that pin. Use a fresh versioned tag signed over the reviewed
merge, source revision, PR number and independent checksum digest.

Record publication only after the publisher has compared the notes and
all eight downloaded files against the verified snapshot in both the
draft and the published prerelease. Keep the source, merge, checks and
platform limitations with the receipt. For deployment evidence, separately
[verify the running image and playback](updates.md#follow-a-local-release-channel).

Keep optional [Android](android.md) builds separate until built, signed and tested on a device. The [ARM64 service](container.md) is a separate download only in the eight-file release. A chart does not include a container image or generate storage credentials.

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
