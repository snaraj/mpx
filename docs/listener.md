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

A trusted host creates each grant out of band. Anyone with the ordinary observer channel can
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

## Listening to one selection

For a local client that only browses and plays, start a dedicated process
with `listener "$INDEX" demo 2 300 --selected`. The host selects this profile
before handing over the private channel. It cannot be combined with
`--control`. The lifetime is 1 to 300 seconds. Closing the channel and
selecting again requires another grant. An external host must budget for
setup, transfer and draining within its own earlier deadline.

1. Request capabilities, then state for the assigned numbered session.
   Expect exactly `catalog.read`, `session.observe` and `audio.read`, a null
   controller and an unused empty session. An occupied session is refused.
2. Send `{"op":"search","protocol":1,"query":"","limit":32}`. Use the
   returned positive `next` as `after` to continue. Stop at null. Each
   search replaces the eligible page, including when the page is empty.
   Rows contain the copy ID, sequence, version, digest if known, size, MIME,
   title, artist, album, codec, channel count, sample rate, bit depth and
   catalog generation. Honor any display generation and source-only marker.
3. Request `detail` with protocol 1, the chosen `track` from the latest page
   and `prepare` set to true. Check that the row still matches and keep
   the full digest. Detail omits catalog generation and returns null tags.
4. Only `read_binary` is now available. Supply protocol 1, that same
   `track` and `sha256`, a byte offset within the file and a count from
   1 through 131,072. A final range can be shorter at EOF. Validate the
   complete MPX1 frame and trailer before using a range.

Only the [timing option](#measure-one-selected-range) below adds a request
field. Catalog and detail replies are bounded to 1 MiB including the newline.
A rejected request, catalog replacement
with a new generation, expired grant or delivery failure ends the channel.
A short error reply can precede closure. Never reuse a failed channel.
The host cancels by retiring the grant and interrupting the transport.
This profile cannot accept in-band changes to authorization or playback.

The restriction is on caller operations. The engine still uses its normal
room lock and can cache a prepared checksum. Use disposable state during
development. This command supplies neither device enrollment nor a network
service. Keep the existing observer for clients that need its full operation
set. The synthetic test profiles below are separate.

### Opening a prepared, read-only publication

A trusted local host can use the same selected protocol with a fixed catalog.

```sh
.local/mpx-native listener "$VIEW" demo 2 300 --published "$APPROVED_SHA256"
```

Obtain the lowercase SHA-256 of the complete `library.mpx` file from the
trusted publisher, independently of the listener and the view being opened.
The digest identifies content. It cannot prove that a device is authorized
or a publication is still active. Never derive approval from the file found
at launch. The command reads the entire catalog once more at startup to
check that exact file before parsing. Every recording must already have a
digest in the catalog. A wrong digest or any deferred row stops startup
before the first reply. Do not retry with a broader mode.

Give the process only the approved, immutable catalog and original files.
Use read-only storage. File replacement ends the channel on detection,
even for a byte-identical catalog. Existing in-flight writes still follow
the delivery rules above. The command reads original display fields,
ignores organization sidecars and uses an empty, channel-local session.
It never opens the persistent room or creates a checksum cache. It does
not validate every media byte on each range. Use verified, isolated media
and keep the file identity checks in place. Original bytes can include
embedded comments and artwork.

The host must separately bind the publisher, library, device, validity
interval and one-use grant, cancel active transports on withdrawal and
reject obsolete approvals after restart. A retained snapshot alone cannot
supply this decision. This command opens no endpoint.

### Measure one selected range

You can separate time spent handling one successful read from time elsewhere
in the exchange. This works on the private selected and published channels
only. [Resident monitoring](observability.md) is independent. Neither option
requires the other.

1. Confirm that the client supports timing and that the host lists
   `--timing` in `.local/mpx-native --help`. Start a fresh, short-lived
   process with one of these commands. The published profile still
   requires a separately approved pin.

   ```sh
   .local/mpx-native listener "$INDEX" demo 2 300 --selected --timing
   .local/mpx-native listener "$VIEW" demo 2 300 --published "$APPROVED_SHA256" --timing
   ```

2. In the client, explicitly opt in for the exchange on that paired host.
   Keep the existing capabilities, state, search and detail sequence.
   Add exactly `"diagnostics_v1":true` to the selected `read_binary` request.
   Omit the field to turn it off. No timing permission carries forward.
   **Never probe an unknown server this way.** An older server rejects extra
   fields and retires the grant. Do not retry a refused or torn exchange.
   Select a fresh authorized grant with timing off for ordinary playback.
3. Validate the entire MPX1 frame before using the measurement. On success,
   a timed trailer begins with `"diagnostics_v1":{"server_us":8300}`
   inside its top-level object. The normal `ok` and `result` fields follow
   unchanged. There is no extra frame. The total trailer limit stays
   512 bytes including the newline.
   An upgraded server with timing off accepts the valid request and replies
   normally. An unavailable clock interval, duration over 30 seconds or
   oversized extension also leaves the ordinary reply intact. Never infer
   a zero duration from an absent field. Error replies contain no timing.

The monotonic interval starts after selected request admission, before
the final authorization checks and dispatch. It includes the read, snapshot checks,
generation recheck and validation of the prepared trailer. It ends before
adding the field or attempting any write. The result is a whole number
of microseconds rounded down, from 0 to 30,000,000. It includes scheduling
and waiting **inside** that interval. It cannot isolate disk time.

Measure the client round trip on a single monotonic clock around the same
exchange. Pair by the one outstanding request on the live grant after
verifying the requested range. Discard unmatched, stale or inconsistent
measurements, including a server interval longer than the client interval.
No clock synchronization, tracking token or extra request is needed.

For example, a 50,000 µs round trip with 8,300 µs measured on the server
leaves 41,700 µs outside the measured work. That remainder can include
request encoding, queueing, parsing, writes, transport and client scheduling.
It cannot by itself establish a network fault or prove rendered audio.
Share only the durations when needed. The raw trailer still names the
selected media. MPX adds no timing log, file, listener or collector.
To disable host timing, omit `--timing` at the next authorized launch.

For a local check with a trusted native build, run this from the repository
root. It uses generated WAV samples and inherited pipes.

```sh
MPX_TEST_BINARY="$PWD/.local/mpx-native" python3 -B -m unittest -v -k range_timing tests.test_local_library
```

## Synthetic observer profiles (offline tests only)

The Rust test host selects one fixed sequence before the first request.
The adapter exists only under `#[cfg(test)]`. No command, configuration,
device or network path selects it. The ordinary protocol 1 observer keeps
its five scopes. Checking each parsed object before dispatch keeps even a
different client from using a wider operation on a scoped grant.

Both profiles bind library `demo`, session 2 and a null controller. Every
request includes integer `protocol: 1`. The first two operations are
`capabilities` and `state` for that slot. State must be empty with a fresh
generation at revision zero. The host grants 1 to 300 seconds once. A
request cannot create, extend, upgrade or transfer a grant.

| Profile | Exact scopes in order | Successful sequence |
| --- | --- | --- |
| Probe | `session.observe` | Seal input after state |
| Read | `catalog.read`, `audio.read`, `session.observe` | After state, prepare one detail and serve three ranges, then seal input |

The read host pins one synthetic copy, its expected detail and an independently
generated reference before opening. The WAV has a 44-byte header and four
seconds of silent stereo PCM16 at 44,100 Hz. Its 705,644 bytes have SHA-256
`0a90d04342bfc159bae46c1dfd351be1d646c6378b5d60b7aee3c722b48c38db`.
Only `detail` with that track and `prepare: true` is allowed. Each subsequent
`read_binary` must name that track and digest. The adapter checks every byte
and the complete trailer before writing, including MIME `audio/wav`, size
and offset. It also hashes the complete recording before delivery.

| Offset | Requested count | MPX1 payload bytes | Trailer bytes including LF |
| ---: | ---: | ---: | ---: |
| 123 | 237 | 237 | 188 |
| 705607 | 64 | 37 | 191 |
| 0 | 705644 | 705644 | 186 |

Allow one outstanding LF-terminated request. Requests and probe replies
are limited to 65,536 bytes, detail to 1 MiB and trailers to 512 bytes,
each including LF. The 8-byte MPX1 header precedes at most 1 MiB of
payload. The two capability replies measure 127 and 155 bytes respectively.
Empty state measures 162. The tests pin both complete transcripts after
mapping the generated track, session generation, release and version.

The adapter shares the listener parser, expiry checks, engine and checked
writer. Extra fields, skipped or repeated steps, mismatches, cancellation,
zero-progress writes and delivery errors terminate that grant. No error
line follows a failed exchange. A successful final checked flush seals
input. Further requests produce no output. The host retains the grant
through final delivery and controls close. Revocation and expiry still
override completion. The host must discard stale buffers, interrupt blocked
I/O and tear down that channel independently.

Only grant lifetime is sampled here. A future host must enforce the absolute
cutoff, idle and blocked-call deadlines, handshake (10 s), each probe and
short read (10 s), preparation (125 s), full read (30 s), render (5 s)
and teardown (20 s). These tests establish no transport security, live
revocation or deployment readiness. Remove the test adapter and its cases
if compatibility fails. Revisit hosting only after independent client and
server qualification.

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

A running server loads and checks a replacement catalog before the scan
publishes it, so requests normally continue through a rescan. When the server
could not get ready in time, a new audio read, state query or playback command
can return `changed` while another reader validates the replacement, and the
first reader waits for that validation. Discard the rejected request. Stop
using buffered data for that attempt, then check the current session and
recording before resuming. Never replay a queue edit automatically. A request
already admitted on the previous snapshot can still finish.

The existing [operator protocol](architecture.md) remains separate and
unchanged. To reproduce the isolated grant and conflict tests, run the
native unit suite through `make check`.
