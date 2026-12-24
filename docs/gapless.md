# Gapless listening in the graphical player

Pause ordinary playback and open **Gapless** in **Collection**. Choose the
selected album or **Up next**, then the first and last tracks. If the room
has a current recording, it comes first in the queue choice. MPX takes a
snapshot of that order and keeps duplicates. The storage estimate counts
each recording once, including copies already on this device.

## Save & play

Select 2 to 1,000 consecutive matching FLAC tracks. MPX downloads and
verifies the first recording in full before starting. It then prepares the
next recording while the current one plays. It saves recordings as they
come up. Skipping a long way ahead can require a fresh download. For a
whole album or playlist before a trip, use [Save album or Save playlist
offline](offline.md). That also makes the first play faster.

Completed downloads stay in **Offline** after you stop. Replaying reuses
matching copies. A local title edit stays in Offline. Gapless follows the
collection labels and reads the preserved original audio. To reclaim space,
select a copy in **Offline**, choose **Remove copy**, then **Remove from
device**. The library on the server stays intact. Stop Gapless before
removing a copy you are playing. Existing unfinished manual downloads
may require **Resume** or **Discard** in **Incomplete downloads** first.

Pausing stops speculative work. A skip cancels stale reads. A short delay before fetching the following
recording avoids downloading every song while you skip. Interrupted
automatic downloads release their private partial data on cancellation.
A verified copy, a manual download and a newer attempt keep their own
ownership. If cleanup fails, check **Incomplete downloads**. A crash can
also leave a checkpoint there.

## Play without saving

Small selections also offer **Play without saving**. This loads and
verifies the entire selection in memory and schedules a single buffer.
The limits for this option are 2–16 tracks, 64 MiB per file, 128 MiB
of compressed data in total, 192 MiB of decoded PCM and 65,536 encoded
frames per recording. Preparation times out after three minutes.

## Controls and connection

Play, pause, previous, next, volume, mute and seek work during the selection.
Seek moves within the current track. Arrow keys skip five seconds across
tracks. **Stop gapless** returns to ordinary playback. This mode leaves
the shared queue and playback position alone. Shuffle, repeat and timed
lyrics are available in ordinary playback.

Keep the collection connected. Gapless is a local session while the
shared player is paused. A room revision, handoff, lost connection, source
change or ordinary playback stops it. The five-second gain cutoff mutes
the audio if successful polls stop. Use **Offline** for disconnected
playback of saved recordings. Other devices cannot remotely seek this
selection.

## Continuity and limits

Inputs must be mono or stereo FLAC, 16 or 24 bits, with a known length.
All tracks in the selection must match in channel count, bit depth and
sample rate. Web Audio must accept the exact rate, between 8 and 192 kHz.
Each file can have up to 4,096 metadata blocks and 1 MiB per encoded
frame. Device storage, transfer speed and decoding capacity still matter.

Save & play verifies source identity and SHA-256 at download. The decoder
checks STREAMINFO, frame numbers, CRCs and sample counts while reading
through a 1 MiB compressed window. It builds sparse seek points as it
goes. A first seek far ahead may need to decode the intervening frames.
MPX schedules up to six seconds of PCM with one additional decoded block
of at most half a second. At stereo 192 kHz the scheduled Float32 data
alone takes about 8.8 MiB. Browser, decoder and storage overhead are extra.

Consecutive blocks share an audio clock with start times derived from
integer frame distances. There is no fade, trimming or inserted silence
at a ready boundary. A late download or slow decode can cause a pause.
After a stall the clock restarts at the next unplayed frame. A manual
skip cancels the old sources and starts the new selection with a short
scheduling lead. No fixed skip latency is guaranteed. The Web Audio mixer,
volume, OS and output device can all affect the final signal.

## Reproduce the checks

Run `make integration` with the [test prerequisites](ci.md). The tests
use existing fixtures and isolated browser storage. No listener or
physical audio output is required.

- `tests/blocks.cjs` compares decoded samples and offsets against FFmpeg
  and checks cancellation, corruption and large file offsets.
- `tests/rolling.cjs` covers joins, bounded scheduling, rapid skips,
  underruns and stale callbacks with a simulated clock.
- `tests/queue-store.cjs` checks download ownership, verified reuse,
  identity changes and local edits.
- `tests/queue-player.cjs` uses the graphical player, actual IndexedDB,
  cached replay and a silent Web Audio render across a join. It compares
  the result at the source's PCM16 resolution and checks the unrounded
  error is at most 0.0001 of one quantization step.
- `tests/gapless.cjs --browser` checks the small in-memory selection
  against the independent PCM reference.
