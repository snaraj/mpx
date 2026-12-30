# MPX 0.8.0 listening and recovery checks

Start with an indexed folder or a connected private library. Keep the server and controllers on the same version. Back up the catalog before changing versions. A 0.1 controller cannot manage shared lists or seek another player. Old lists remain private and existing offline copies upgrade on opening the player. Close other windows during the upgrade. A previous client may be unable to open the upgraded device store.

See the [alpha acceptance table](release.md#alpha-acceptance) for tests beyond this walkthrough.

## Listen on two screens

1. On one controller start a recording, seek into it and queue the same track twice. Open **Playback** on the second controller. Check that the first keeps playing.
2. Choose **Take over here**. Check that the old output stops and the new output resumes from the last reported position. Pause and transfer back. Paused playback should stay paused. See [position sampling and lease expiry](continuity.md).
3. [Make a playlist](project.md#make-a-playlist) with a repeated song and library sync enabled. Open the list on both controllers. Move one entry on the first, then try a different move on the stale second screen. Reopen the list after the conflict. Check that the first move and both occurrences survived.
4. Clear the sync checkbox for a device-only list. **Copy to library** makes a separate shared list. Shared edits require a connection. Everyone controlling the same library can see and change shared lists. Each playlist holds up to 500 entries. Reopening refreshes the list.
5. [Save an album or playlist](offline.md), interrupt the transfer, resume and disconnect. Play a saved copy, edit its title and compare the source. Open **Offline** and play the saved playlist. Verify the name, exact versions, order and duplicates after restarting. Adding an entry later does not automatically download it.
6. Press **Play** on an album with compatible FLAC tracks. Check [automatic joins](gapless.md) in album order and after changing the queue. Inspect the release, credits, local lyrics and [artist and metadata views](organizing.md). Missing credits or lyrics require a source.

## Phone playback and Windows updates

The [portable player](portable.md) can play selected files entirely on the phone. A compatible browser can remember them on that device. It has no transport to the hosted library. A device needs an authorized connected player for server streaming and handoff. Browser emulation cannot establish performance on a physical phone.

Use the [incremental watcher](transfer.md#incremental-import) for a verified read-only music share. Disconnect the share during import and restore it. Check that completed copies survive, conflicts remain untouched and the importer retries unpublished batches.

## Check artwork before playback

Use a synthetic library with an independently approved
[display attachment](display.md#approve-one-display-attachment). Check
the cover and ordered credits before selecting a recording. Try a
picture-only approval separately and check that it reveals no labels or
album association. Withdraw the visit and verify that the host clears the
page. Neither check should request audio.

The restricted listener cannot supply this approval. An installation
without a display host cannot complete this check. Record the missing
capability separately from any artwork shown during playback.

## Diagnose a delayed start

Play a generated track with the default settings first. Ordinary playback
needs no diagnostics or monitoring setup. In the desktop player, open
**Settings → Developer** and choose **Enable diagnostics**. Repeat the
attempt, then choose **All operations** to see whether library work
overlapped playback. Overlap alone cannot explain a delay.

Choose **Stop**, then **Preview report**. Check the final line before
sharing. Events can expire after five minutes or be overwritten when the
buffer fills. Both counts cover the whole capture, even when you select
one attempt. Repeat an incomplete test with a fresh capture. See the
[diagnostic guide](diagnostics.md) for stage meanings, live sharing
and how to stop a local reader.

For an optional server check, enable [operator metrics](observability.md)
on a disposable instance. Try the same search with the test media available
and temporarily unavailable. Request a recording in each case. Verify that
the media read fails when the files are missing and succeeds after they
return. Stop the consumer and repeat the read to check that playback stays
independent of the observer. Return to the original configuration.

## Deployment and recovery

Run [the independent delivery checks](ci.md) before selecting an image. Keep one writer. [Local reconciliation](cluster.md) and [Flux](flux.md) are mutually exclusive. Flux requires an existing approved source, staging and service account. Offline evidence checks cannot activate a controller or prove cluster recovery.

[Back up and rehearse recovery](recovery.md) into empty private storage. Check the manifest independently, then validate a fresh index and playback before switching. Rolling back an image cannot recover missing media or reverse an incompatible catalog migration. Keep the previous volume intact.
