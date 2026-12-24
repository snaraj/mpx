# Gapless listening in the graphical player

Pause ordinary playback, open a release in **Collection** and click **Gapless**.
Choose the first and last tracks in album order, then **Play selection**.
The dialog shows the length, format and decoded size. For a long album,
choose a smaller section. Playback starts after the entire selection is
verified and decoded.

Use the usual play, pause, previous, next, volume, mute and seek controls.
The slider seeks within the current track. The arrow keys skip five seconds
and can cross a join. **Stop gapless** returns to the paused player. The
Playback devices panel also has a stop button. The end of the selection
returns to the paused player without advancing the shared queue.

## Limits and ownership

- This opt-in mode plays **2–16 consecutive indexed FLAC tracks** on this
  device. Use ordinary playback for offline copies, playlists, shuffle,
  repeat, timed lyrics and other formats.
- The tracks must match in sample rate, channel count and valid bit depth.
  Supported input is mono or stereo, 16 or 24 bits, with a known frame count
  and a rate from 8 to 192 kHz that Web Audio accepts at that exact rate.
- The limits are 64 MiB per file, 128 MiB of compressed input in total and
  192 MiB of decoded PCM, about 9½ minutes of stereo at 44.1 kHz. The player
  reads one file at a time. Browser buffers and verification require extra
  memory. Each file may have at most 4,096 metadata blocks and 65,536 FLAC
  frames, with at most 1 MiB per encoded frame. Preparation times out after
  three minutes.
- Leave the collection connected. The selection never claims a room lease.
  A new room revision, transfer of control, lost connection, source change,
  or ordinary playback cancels the selection. The local player observes
  remote changes on its next poll. A five-second gain cutoff limits playback
  if successful polls stop. Other controllers cannot remotely seek this
  private selection.

## What is continuous

The player checks deferred versions, reads pinned bytes through the native
verified route or verifies browser ranges with SHA-256, and checks FLAC
frame numbering, CRCs and actual sample counts. It reconstructs signed
integers directly into one planar Float32 AudioBuffer. One source is
scheduled for the entire selection. Track labels follow its audio clock.
A pause, seek or skip can replace that source. Automatic joins require no
timer, extra decode, network call, fade, silence insertion or trimming.
Silence already in the recording remains intact.

The guarantee is about PCM continuity in this mode. The Web Audio mixer,
volume control, OS and device may change the final output. Ordinary playback
and the portable player keep their existing behavior.

## Targeted checks

Run `node tests/gapless.cjs` with the existing synthetic demo and FFmpeg.
The test compares every stereo sample with independently decoded references
and checks limits, failures and transport operations. With the project's
existing Playwright and Chromium, use `node tests/gapless.cjs --browser` to
also render the production scheduler through OfflineAudioContext and test
the current app controls. The UI test uses the shared player modules, a
fixture-backed indexed transport and a silent offline audio graph. No
listener, audible output or new recording is required.
