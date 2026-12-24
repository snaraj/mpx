# Playback validation

## Silent local regression

From the checkout root, use a reviewed native build and the existing synthetic demo. Pass the real demo directory directly. The integration workspace may contain a symlink to it, which the harness rejects.

```sh
python3 -IB tests/stress.py .local/mpx-native .local/demo
```

The harness creates a private temporary index under the working directory and deletes it on exit. It reads the demo in place. Only the Rust `index` and `serve` commands run. Three independent processes share the catalog and room over local standard input and output pipes. No player UI, decoder, audio device, network connection or listener is involved.

A successful run exits zero and prints one aggregate JSON record. A failed check or the 90-second deadline produces a nonzero exit. Allow additional time for cleanup in an outer runner.

- All eight copies must match independent fixture sizes and SHA-256 values. Every streamed range is compared byte for byte and each reconstructed stream is hashed again.
- Each copy gets twelve seek requests, including backward jumps, revisits and a read crossing EOF. Each round also submits a search and a full cover request before reading replies. Search results must match the expected copies. Cover bytes and digests must match the associated fixture.
- A killed reader leaves a partial range reply. A restarted reader must recover the exact room and reproduce the prefix and complete range. A second interruption discards a queue command acknowledgement. Retrying its old revision must fail without consuming the next occurrence of the same recording.
- Invalid input must produce the expected errors. An oversized line must end its pipe. A new process must still see the saved queue.

The three latency distributions report nearest-rank p50, p95 and p99 in milliseconds over 96 requests each. Timing starts before writing a request and ends after parsing and checking its reply, including base64 decoding where applicable. These are client-observed timings under load. Indexing, full-stream verification and restarts are outside the samples. Repeat with the same build settings and workload when comparing runs. A byte offset is a storage position. Only the player and a measured output can establish seek timing in media seconds.

## Physical device checklist

**Status — untested.** This is a plan for a separately authorized physical bench run. Keep system volume and mute unchanged. Use only the approved fixtures and an isolated measurement path with speakers and headphones disconnected. Leave checks without a suitable capture path marked unverified.

### Before a run

- [ ] Record a run label, build revision, client and OS versions, device class, output route and negotiated format. Include sample rate, valid bits, channel map, mixer or exclusive mode, processing, codec and buffer size when known. Record unknowns explicitly. Keep serial numbers, paths, account data and device identifiers out of the report.
- [ ] Choose known points in both editions of the same title, a 44.1 kHz FLAC, a high-rate FLAC, WAV and MP3. Record fixture labels, selected edition, expected channel order, durations and seek targets. Establish an independent decoded reference at source format. Account for codec delay and padding separately for lossy files.
- [ ] Identify the last measured point along the route. Use a hardware digital tap for digital samples or a calibrated recorder connected to the physical line output for analog measurements. A software loopback ends at its tap. A DAC rate indicator establishes only the indicated format.
- [ ] Establish the offset and drift between the controller clock and measurement clock. Document calibration uncertainty and set acceptance limits in advance for start, pause, seek error, recovery delay and gaps. Keep cold and warm runs separate.

### Trace each action to the output

| Check | Evidence to retain privately | Acceptance |
| --- | --- | --- |
| [ ] Select and start | Selection time, edition, verified input, decoded frame range, first matching captured waveform and route | The intended copy and channels reach the chosen output within the declared start limit. |
| [ ] Seek under load | Repeated forward, backward and near-end targets while browsing and opening covers. Pair each request with the first matching output segment. | The final target wins within tolerance. Count stale segments, stalls, gaps and duplicated frames. |
| [ ] Pause and hand off | Controller commands, owner, revision, player events and synchronized capture of each measured output | The former output stops within budget. No unintended overlap or restart occurs. |
| [ ] Advance repeated entries | Queue before and after each advance, occurrence numbers and captured track boundaries | Exactly one occurrence advances per accepted command, including adjacent repeats. A stale retry has no effect. |
| [ ] Interrupt and restore | Stop the test player during a read, then separately lose a command acknowledgement. Record peer state, recovered queue, lease expiry and output before and after restart. | Acknowledged edits survive. Reconnect reconciles the revision before retry. Expired ownership pauses on the next state poll. Record actual resume position separately. |
| [ ] Device interruption | Sleep and wake or disconnect and restore the isolated measurement route when safe. Record route changes, format changes and output gaps. | No unexpected output route, duplicate playback or silent loss of queue entries. Confirm the restored format and first valid output. |
| [ ] Sustained playback | Full track captures across format changes with simultaneous browsing. Record elapsed time, underruns, discontinuities, drift and clipped samples. | Report every discontinuity against the declared limits, including failures that recover automatically. |

### Close the evidence record

- [ ] At a digital tap, compare aligned integer samples, frame counts and per-channel differences with the independent lossless reference. Document any delay removed. Claim exact agreement only at that tap and format when every sample matches. Report resampling, gain, lossy encoding or analog capture with appropriate signal measurements.
- [ ] For each route and action, report successful trials, failures, timeouts, timing percentiles, worst case and uncertainty. Link each failure to a private trace and the corresponding output segment. Keep missing measurements visible. Do not infer a device result from room state, a moving playhead or the pipe report.
- [ ] Publish only aggregate results and the scope of each observation. Keep raw captures, logs and identifying hashes private. Mark every unchecked route unverified.
