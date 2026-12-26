# Listener protocol 1 · local development

Use this optional interface to develop a client against a disposable catalog.
The host runs one short-lived MPX process per local channel. The command opens
no network port. The operator chooses the index, a stable nonpersonal library
label, a numbered session and a lifetime of 1 to 86,400 seconds. The example
gives one private local caller five minutes of reading and observation.

```sh
make native
.local/mpx-native listener "$INDEX" demo 2 300
```

Send one JSON object per line. Finish each line with a newline. The 65,536
byte limit includes that newline. Wait for a complete reply before reusing
the channel. Here are four requests in order.

```jsonl
{"op":"capabilities","protocol":1}
{"op":"search","protocol":1,"limit":10}
{"op":"state","protocol":1,"session":2}
{"op":"revoke","protocol":1}
```

## Authority and lifetime

A trusted host creates each grant out of band. Anyone with the channel can
read the selected library, artwork, original media and shared playlist data.
Use only private inherited pipes. Never forward a shell, operator pipe or
this command directly to remote callers. The protocol has no login, device
pairing, encryption or network authentication. A remote adapter would first
need an approved route, authenticated device identity, per-grant revocation
and transport protection. A caller able to start its own server has the
permissions of the launching account. This interface cannot restrict it.

A successful reply has ok set to true and a result. The capability result
includes protocol, library, session, audio framing (MPX1), scopes, and a
controller ID or null. The host can append `--control` to issue a fresh
controller ID and allow playback changes in that one session. An ID is a
coordination label. Never send client, library or grant fields in a request.

A revoke request permanently retires its own channel. The host can terminate
the local process to close access. No operation on this channel can issue a
grant, extend it, reassign it or revoke someone else's access. Reads after
expiry or revocation return errors without payloads. Already delivered bytes
and intentionally saved copies remain on the device. A control may have
committed even when expiry or host retirement suppressed the reply. Probe
with a fresh grant before retrying so an enqueue cannot be applied twice.
A host with multiple grants can
check fresh state only through a new authorized grant on the same running
engine and session. Standalone processes have separate in-memory sessions.
Starting another process cannot recover that state. An abandoned owner's
[lease](continuity.md) expires by the normal rules while the engine runs.

### Retiring a busy listener

A host embedding the runtime can keep the handle from `Listener::revoker()`
before handing a listener to a worker. Calling `revoke()` on this handle is
permanent and idempotent. A second worker can keep reading the same engine.
The handle stays in the trusted host and is never serialized. The standalone
command still uses in-order requests and process termination.

The runtime checks the grant before dispatch and after the source returns,
just before admitting a reply to the transport. Retirement during that
interval discards the prepared range, even when the disk read succeeded.
The reply contains only the JSON error `revoked`. A pending disk read may
still need to finish. Expiry uses the same checks and returns `expired`.

### Delivering a pending binary reply

The local stdio command and embedding hosts use `Listener::pending(line)`
once per request within the line limit. An oversized line produces one
`invalid` reply and ends the stream. An unterminated final request is
invalid and cannot commit a control.
`delivery::Reply::Json` carries the ordinary frame, including denials and
the self-revoke acknowledgement. The host remains responsible for ordering
JSON delivery with retirement. Queuing a raw frame from `reply` loses
the delivery checks below.

`delivery::Reply::Binary` owns the original range and exclusively borrows
its listener. Keep at most this one pending reply per grant. Call its
consuming `write` method with the writer for that same channel. It uses the
existing MPX1 framing and borrows slices of the payload. Dropping an
undelivered reply or failing a write retires the grant. An expired grant
stays expired. A successful write permits the next request.

The runtime checks revocation and expiry before each underlying write,
including short-write and interrupted retries, before flush and once more
on return. Retirement observed before the first write sends zero bytes.
After a prefix, the runtime stops without appending an error or retrying
the frame. Close the channel on **any** delivery error.

A call is admitted at its last successful check. Retirement can race the
call itself, including the gap between that check and entry into the
writer. One admitted write may still accept its entire slice of up to
16 KiB. An admitted flush may release all previously buffered bytes.
Even a complete frame may already have reached the client when delivery
reports retirement. The runtime cannot interrupt a blocked call, recall
bytes or attest to receipt. No later call is admitted once retirement is
observed.

Stdio exits the request loop on a delivery error, including expiry during
binary delivery. A request that finds an already expired grant still gets
the ordinary JSON denial. An in-order revoke request cannot interrupt an
earlier write. A blocked stdout can stall until the reader drains or closes
the pipe. Bytes already accepted by stdout may be flushed on exit.

Choose a writer with bounded waits and independent cancellation. Set
deadlines for idle grants and stalled output. `Revoker::retired()` reports
explicit revocation only. The runtime samples expiry during requests and
delivery. The host must enforce its own deadline even while a call blocks.
Keep queue locks out of blocking I/O. Serialize queue insertion with
retirement and check both the latch and deadline under that lock. Discard
queued output and abort the affected transport without flushing stale
buffers. Ensure delayed completions cannot refill the queue. The client
discards incomplete and retired replies. Keep other grants independent.

The Rust tests `host_retires_in_flight_range_without_stalling_other_grants`
and `host_delivery` exercise dispatch and delivery using local synthetic
data. They do not exercise an encrypted connection or a phone.

## Operations

All requests carry integer protocol 1. Start with capabilities. The next
state request is a clientless probe. Use session 1 through 8 only on state
and control. Each subsequent control uses the last session_rev, never the
numeric rev field. Follow [position and session rules](continuity.md).
The host supplies the controller on later polls and controls. The allowed
actions are select, sequence, enqueue, prepend, move, remove, play, next,
clear, pause, leave, take, seek and position. Bind leave and take to track
and occurrence. Explicit takeover preserves paused playback. The here
override is unavailable.

Each standalone process owns its own temporary slots. Two standalone
commands cannot share a queue. Multiple grants on the same engine can
share a slot as exercised in the Rust tests. This is separate from the
persistent operator room. Keep the last good state on disconnect and
discard pending gestures and delayed replies.

Use search, detail, artist, lyrics and cover for browsing. The playlists
operation accepts list and check. File edits, playlist writes, arbitrary
paths, administrative commands and unrecognized fields are unavailable.
Prepare a recording and use the exact digest, copy ID and offset for
read_binary. Request 1 to 1,048,576 bytes. On success read the 00 4d 50 58
header, big-endian 32-bit length, payload and JSON trailer. An error is a
plain JSON line. Verify size, track, digest and offset before consuming the
range. A valid last block can be shorter than requested. Drop a truncated or
cancelled stream and start a new channel. Verify the full file before saving.
The SHA-256 identifies the entire copy. A partial read alone cannot establish
that digest. A remote adapter must authenticate the channel and bind each
reply to the same server, library, grant, content version and outstanding
request. Validate the matching trailer and exact expected length, including
any short final block, before consuming the range.

## Error handling

| Error | Action |
| --- | --- |
| unsupported_version | Stop and check compatibility. Never retry using an operator interface. |
| negotiation_required | Send capabilities before other operations. |
| probe_required | Read the selected session before issuing another command. |
| forbidden | Check the selected slot and granted scopes. Remove unsupported fields. |
| revoked or expired | Stop using this channel. A new grant requires the host. |
| changed | Refresh the stale state or copy. Discard the rejected gesture. |
| missing, invalid or range | Correct the selection or input. |
| busy or unavailable | Back off, preserve local state and check the source. |

The existing [operator protocol](architecture.md) remains separate and
unchanged. To reproduce the isolated grant and conflict tests, run the
native unit suite through `make check`.
