# Continuous playback

Press **Play**. The player prepares the next compatible recording automatically
while you listen. This works with albums, queued tracks, playlists, repeats,
saved albums and the [portable player](portable.md). The queue keeps duplicate
entries. Changing the order replaces the predicted track. You can still pause,
skip, seek, change the volume or [move output to another device](continuity.md).

## What gets saved

Ordinary streaming uses temporary memory. Use [Save offline](offline.md) to keep
a recording on this device. Matching saved copies can supply the audio.
Removing a saved copy leaves the source library intact. To keep listening with
the server disconnected, start playback in **Offline**.

The indexed player reads the current recording in 512 KiB ranges. After a short
delay it preloads one successor, up to 128 MiB for a complete file or the first
2 MiB for a larger file. A skip cancels obsolete speculative work. Source
identity and range checks precede decoding. The final range waits for a matching
whole-file SHA-256. Earlier ranges can play before that comparison completes.
A failed checksum stops playback. MPX never retries rejected bytes in a
second decoder. After an output interruption, press **Play** to retry.

## What to expect at a boundary

For matching FLAC tracks the player schedules the last sample of one recording
and the first sample of the next on the same audio clock. There is no added
silence, overlap, trimming or fade. Silence in the recording remains intact.
The shared room advances at the audible boundary. The player waits for that
change to be acknowledged before scheduling a third recording.

The decoder accepts mono or stereo FLAC with known length, 16 or 24 bits,
and sample rates from 8 to 192 kHz. The browser must accept the rate.
Sample rate and channel count must match across the join. A 16-bit track
can follow a 24-bit track or vice versa. Each track keeps its own decoder
and both depths fit exactly in the shared Float32 audio buffers.
Other formats use ordinary browser playback. A format change, a slow read,
an output device change or a browser interruption can cause a pause.
A manual skip can require new data. A first seek far ahead may have to
decode intervening frames. The browser, operating system and hardware can
all affect the final output.

The decoder checks STREAMINFO, frame numbers, CRCs and sample counts.
For compatibility, the graphical player also reads older LPC frames where
warm-up samples occupy the entire first Rice partition. This falls outside
[the FLAC specification](https://www.rfc-editor.org/rfc/rfc9639.html#section-9.2.7).
That partition still carries a parameter and contributes no residual samples.
The command-line reference decoder remains strict.

Scheduling uses a rolling six-second PCM window plus a decoded block.
At stereo 192 kHz, six seconds of Float32 samples take about 8.8 MiB.
Compressed data, browser and decoder overhead are additional.

## Rendering on an offline audio clock

An accelerated Web Audio render can finish while the decoder is still
refilling the six-second window. In WebKit, keeping a buffer source or its
completion listener alive in JavaScript can also insert silent blocks in
one stream while another on the same clock remains exact.

With an `OfflineAudioContext`, MPX pauses the render at the beginning of
the quantum containing a block's first frame. It submits the buffer with
its original start time and offset, then lets the graph own the source.
At the first boundary after the last sample, MPX releases the queued frames
and waits for any refill before resuming. A final partial quantum uses the
context's completion event. Cancellation removes pending work and silences
the active output at the current frame before disconnecting it. This keeps
old samples out even if the graph applies the disconnect a quantum late.
These pauses cost render time without adding frames to the signal.

Ordinary playback, including playback from saved files, uses a running
`AudioContext`. It keeps native stop and completion handlers. Accelerated
renders cannot establish what a physical audio device played.

## Reproduce the checks

Run `make integration` with the [test prerequisites](ci.md). The suite uses
existing recordings, isolated browser storage and silent or muted rendering.

- `tests/blocks.cjs` compares samples and offsets against FFmpeg.
- `tests/rolling.cjs` and `tests/automatic.cjs` exercise timing, rapid skips,
  edits, late reads, cancellations, interruptions and lease expiry.
- `tests/queue-store.cjs` checks transient reuse and persistent copy isolation.
- `tests/gapless.cjs` and `tests/queue-player.cjs` check joins against
  independently decoded PCM through the graphical player. Run
  `node tests/gapless.cjs --browser` for the focused offline regression
  in Chromium and, on macOS, WebKit. It compares both channels at the
  original frame indices, including sparse markers, dense audio, a slow
  refill and a cancelled read. It repeats cancellation with the old output
  still connected. A deliberate 128-frame delay must fail the comparison.
- `tests/normal-play.cjs` checks ordinary playback, remote controls, handoff
  and disconnected playback against a disposable Rust catalog.
- `tests/portable.cjs` checks the standalone player, including its queue.
