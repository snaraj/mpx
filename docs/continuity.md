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

## Independent playback sessions

Existing controllers keep using the shared, persisted room by omitting
`session` and `session_rev`. The native server also accepts eight temporary
sessions per library over the same `state` and `control` operations. A session
chooses a queue and playback position. The controller that owns its lease
supplies the audio output. Changing the library, session or output are three
separate decisions. A new player window starts in the shared room.

1. Probe a slot with `{"op":"state","session":1}` before sending a client ID.
   Use a JSON integer from 1 through 8. Expect the same `session` and a
   nonempty opaque `session_rev` string in every successful reply. Stop if
   either is missing or mismatched. Older servers can ignore extra fields.
2. Include the slot on every poll and control, including progress, queue edits
   and takeover. Poll with a distinct `client` per controller and session to
   refresh its lease. For a control, send the latest `session_rev` **in place
   of** the numeric `rev` request field. An older server requires `rev` and
   therefore rejects this command. Keep using the numeric response `rev` for
   ordering updates within the session. Progress still uses `position_seq`.
3. On `changed`, poll the same slot again. A revision from another slot,
   library or server lifetime cannot authorize an edit. On reconnect, discard
   pending gestures and cached revisions, then probe again. Never retry a
   failed scoped command against the shared room. Send session fields only
   with room operations. Library queries, playlists and audio ranges stay
   scoped to the selected source.

The first poll opens an empty slot. The server process holds up to 32 slots
across libraries and returns `busy` at capacity. Each queue holds up to 500
entries. Lease expiry pauses playback and retains the queue and checkpoint.
Slots survive controller disconnects until the server process exits. Proxy
connections to one running server share its slots. Separate `serve` processes
have separate slots even when using the same directory. Only the shared room
survives restart, backup and recovery. The existing room lock and bootstrap
checks still apply. Session numbers and revisions provide no access control.

In the indexed player, open **Playback → Listening session**. Select a number and press **Join session**. The player checks the server response, releases its own playback lease (even when paused) and reloads the window. Session storage keeps the choice for that window only. Rejoin after a server restart. Keep the source and slot together when routing polls and commands.
For a destination switch, use **Take over here** within the same slot. Verify
both playing and paused transfers with two controllers through the same server,
then restart it and confirm that old scoped commands fail and the persisted
room still opens.

## Agent CLI

`mpx session` emits one JSON request line on stdout. The caller sends it to
the existing server and checks the server's JSON reply. A successful CLI exit
means the request was generated. Only a server reply with `ok` set to true
confirms acceptance. The command starts no player, process or listener.

On Linux with an already running MPX server, inspect slot 2 through its local
proxy. The first command emits a clientless poll.

```sh
mpx session 2 state | mpx proxy
```

For controls, supply one complete successful reply on stdin and close the
input. The limit is 65,536 bytes including the optional final newline.
Use the exact reply you inspected when deciding on the edit. These examples
show the full pipeline for a controller called `desk` that owns a selected
track. Each starts with a fresh poll.

```sh
mpx session 2 state | mpx proxy | mpx session 2 pause --client desk | mpx proxy
mpx session 2 state | mpx proxy | mpx session 2 seek 4200 --client desk | mpx proxy
```

On macOS, keep one `mpx serve DIRECTORY` process open in the calling agent.
Write each generated line to its stdin and read one reply line from its
stdout. Feed that reply to the next CLI invocation through a separate pipe.
Restarting `serve` loses all temporary slots. A fresh process per command
cannot continue an earlier queue.

| Action after the slot | Effect |
| --- | --- |
| `state` | Inspect the slot without claiming or renewing a lease |
| `select ID` | Start a catalog track as a new occurrence |
| `enqueue ID` | Append a catalog track, including a repeat |
| `play`, `pause`, `next` | Resume, pause or advance the queue |
| `seek MS` | Set an unsigned 32-bit millisecond position and preserve pause |
| `take` | Explicitly transfer the selected occurrence to the supplied client |

Every control requires a trailing `--client ID`. Supply the actual output
controller's identity. IDs use 1–64 ASCII letters, digits or hyphens. If the
reply has an owner, only `take` can name a different client. A controller must
still render audio and maintain its lease. The CLI cannot authenticate a
caller, render audio or keep an unattended session playing.

When a rescan removed the current recording, `play` and `take` return `missing`
and change nothing. The output controller can still use `pause`, `next` and
`select`. For another controller the CLI refuses these with `changed` until the
output controller's lease is released or expires. Then poll again. The same
recording plays again once a rescan finds it.

The CLI copies the scoped revision and binds seek and takeover to the
observed track and occurrence. It rejects malformed, unscoped and wrong-slot
replies. A local error exits nonzero with JSON on stderr and no request on
stdout. Check every pipeline stage. The server checks freshness under lock.
After a conflict, inspect the new state before deciding whether to retry.
