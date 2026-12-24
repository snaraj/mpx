# Continuing playback on another controller

Open **Playback** on a second controller connected to the same indexed library.
The elapsed time and slider follow the output device's last reported position.
Drag the slider or use Left and Right to seek by five seconds. A seek keeps the
same output device and leaves paused playback paused.

Choose **Take over here** to move output to this controller. A playing recording
continues from the last accepted position. A paused recording waits for **Play**.
If the browser blocks audio, press **Play** on the new device. Selecting the
recording again starts a new occurrence at zero, even when the queue contains
the same recording twice. Moving or adding upcoming tracks keeps the position.

## Timing and recovery

The output device samples its media clock at most once per second while it
advances. An owner pause can include a final sample. A remote pause uses the
last accepted sample. The controller never estimates progress from wall time.
Polling, buffering, browser suspension and network delays can leave the display
behind and cause a short repeat or overlap on handoff.

The indexed player pauses buffered audio after 10 seconds without confirmation
of ownership. The deadline runs from the start of the last confirmed request,
so even a stalled poll cannot extend it. This allows for the room's 3-second
heartbeat interval and leaves 2 seconds of margin before expiry. A suspended
browser can delay timers. The player checks again when the page becomes visible
and before starting audio. Reconnecting alone does not restart a stopped output.

After 15 seconds without a lease refresh, the next room request clears the
owner and pauses the room. The position survives. Press **Play** to continue.
Reloading a controller does not reclaim an existing lease. Saved offline playback has its own clock. [Automatic joins](gapless.md) in the connected player follow the shared queue.

## Room protocol

The existing `state` and `control` operations carry the position. Room storage
and replies omit `position_ms`, `position_seq` and `seek_rev` until the first
checkpoint or seek. Missing fields in an older room mean zero. Each new
occurrence clears the three fields. Use updated controllers at both ends for
handoff and remote seeking.

* Send `control` with `action` set to `position`, the current `client`, `rev`,
  `track`, `occurrence`, `position_seq` and a strictly increasing `position_ms`.
  Only the playing owner's client ID can report. An accepted sample increments
  the sequence and refreshes the lease without changing the queue revision.
* Either controller can send `seek` with `client`, `rev`, `track`, `occurrence`
  and `position_ms`, including zero. This advances the revision and sequence.
  The room retains the seek revision across queue edits so an output device
  that missed a poll can still apply the jump.
* The player includes `track` and `occurrence` on `take`. The room preserves
  the checkpoint and play state. An owner may include those same identifiers
  and a forward `position_ms` on `pause`.
* On `changed`, read fresh state. Discard stale samples and gestures. A
  same-revision report updates the display without restarting the source.

Times are unsigned 32-bit integer milliseconds. The player bounds seeks using
the available duration. The room checks track availability and the numeric
range only. Controller IDs coordinate trusted clients in the existing private
transport. They are visible in room state and provide no authentication.
