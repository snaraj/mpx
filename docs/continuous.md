# Continuous FLAC output

`mpx join-flac FILE...` writes one raw PCM stream to standard output. Supply
one or more local, regular native FLAC files in playback order. Repeating a
file repeats all its samples. There is no container header or track marker.
Success is silent on standard error. Check the exit status before using a
capture as a complete recording.

The first track sets the sample rate, valid bit depth and channel count.
Every later track must match all three, including depths that occupy the
same number of bytes. A mismatch returns `changed` before any bytes from
that track reach the writer. The command exits with status 1 and a short
error on standard error. Diagnostics omit file names.

## Native writer contract

- `continuous::format(path)` reads metadata and returns `(rate_hz, bits, channels)`.
  The decoder accepts nonzero FLAC rates, 4 through 32 valid bits and one
  through eight channels. The device must support the selected format.
- `continuous::stream(paths, writer)` checks each track on the same open file
  it decodes. Keep the inputs stable between the format query and playback.
  The writer receives signed little-endian integers in FLAC channel order,
  interleaved by sample frame. Each sample occupies `ceil(bits / 8)` bytes.
  Non-byte-aligned samples are right-aligned and sign-extended.
- The return value counts sample frames per channel. For example, 57 frames
  of 24-bit stereo occupy 342 bytes. The writer stays open across tracks and
  receives one flush at successful completion.

The decoder checks frame numbering, header and frame CRCs, and declared
sample totals when present. It counts actual decoded frames even when the
total is unknown. It skips the optional STREAMINFO MD5. A corrupt frame
stops decoding before that frame is written. Earlier output can remain, and
an I/O failure can leave a partial write. No later track is attempted.

At each join the last sample frame of one track is immediately followed by
the first of the next. Encoded silence is preserved. There is no padding,
trimming, crossfade, gain, dither or resampling. This guarantee ends at the
PCM writer. A real-time consumer must buffer for file and device latency.
The normal player UI is unchanged. This command does not verify device
timing, OS mixing or DAC output.
