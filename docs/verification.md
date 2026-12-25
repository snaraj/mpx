# Native verification

Run `make ci` on trusted local source. The gate runs compiled unit tests, the organizer and full catalog benchmarks, the browser harness and the reference suite. Run `make delivery` on a signed source commit for the separate ARM64 service and image checks. See [CI](ci.md).

Measure startup, first facet construction, repeated filters and rescans separately. The synthetic tests measure metadata workloads. They say nothing about disk transfer time for an equivalent number of recordings. Use [the full-catalog recipe](../src/scale_tests.rs) to include peak memory during replacement.

For an authorized FLAC compare `mpx decode-flac` on standard input with independent raw signed little-endian integer PCM at matching sample rate, bit depth and channel count. Check both exit statuses before comparing length and every byte. Separately compare streamed byte ranges with the source and check actual playback progress and seeking in each player. An integer PCM match ends at decoder output. It does not certify OS mixing or DAC output.

## Buffered FLAC regression checks

Use the same source PCM for every build and compare every resulting byte. Include stereo 16-bit and 24-bit material at 44.1, 48, 88.2, 96, 176.4 and 192 kHz. Include a short final block. Run the Rust FLAC tests in both debug and optimized builds. They exercise partial words, frame limits, padding, long residuals, short reads, invalid footers and alignment across successive frames.

Measure first PCM from a fresh process separately from sustained decoding. Alternate old and new builds, prewarm the inputs, and compare medians, p95, CPU time and peak resident memory. Repeat with the reader limited to 1–4 bytes per call. The fast path only reads words already available in the buffer. Repeated tiny refills may cost more than the byte-at-a-time path. Keep this case separate from file and buffered stream results. Do not extrapolate command timings to a browser or an output device.

## Historical reference player results

Measured 23 December 2026 with generated music. The source library on the Windows computer was unavailable during these runs. No personal recordings, playlists or images were used.

## Review regressions

The revised local gate passed 79 tests. Its browser run verified immediate
pause on ownership loss, recovery at the same revision, a disconnected pause
racing a queue edit, repeated track starts, stale edit rejection, a replaced
source and a wrong but valid cover. The last case left all three offline stores
empty. The original measurements below describe the earlier synthetic
prototype. The private PR records delivery results for each reviewed commit.

## Evidence by workflow

| Check | Observation |
|---|---|
| Ingest | 8 recordings, 6 releases, 5 invented artists. Six FLACs, a PCM WAV and an MP3. The Mac indexed all eight. The Pi initially skipped MP3 without FFprobe. The native MP3 reader brought its total to eight. A subsequent scan found eight unchanged, zero skipped. |
| Preservation | Transfer of three synthetic recordings and three accompanying images sent 15,731,296 bytes. An identical repeat skipped six files and sent zero media bytes. Automated checks cover name conflicts, altered sources, links, interrupted transfers and hash failures. |
| Select the right copy | Two *Light Between Islands* recordings share artist, title and album. Search returned two sleeves, and selecting Night Edition reported the intended release. The list showed eight tracks. |
| Server bytes | Retrieved 33,942,290 bytes in 68 requests from the ARM64 server through the private pipe. All eight SHA-256 values matched the independent local originals. Per-request median 98.21 ms and p95 144.45 ms, including framing and decoding base64. |
| Audio | macOS Core Audio decoded each of six streamed FLACs to integer PCM at the source rate and depth. FFmpeg decoded the matching originals. All 7,844,264 stereo frames matched. |
| Remote playback | Two isolated browser contexts shared a private server connection. The first rendered and sought past 70% of the song. The second paused, resumed, queued another recording and advanced the first. A separate test used two independent local server processes on the same database. Two concurrent SSH channels were intermittently unavailable. |
| Disconnect | The test bridge refused server requests. The client reloaded from its local shell, selected its saved copy, edited TITLE, reloaded again, and advanced playback from a local blob. This simulates transport loss without changing network policy. |
| Offline integrity | FFprobe read the edited FLAC title. Before and after decoding with FFmpeg gave identical PCM. The Chromium Web Audio offline test also reproduced all 1,078,560 stereo frames of the 16-bit song. |
| Restore | After the bridge came back, the server title and the edited title were both visible in their respective libraries. A subsequent live run lost its SSH window while disconnected. After restoration, the full live test passed again with the playback lease enabled. |
| Display | A sandboxed Chromium build ran the actual desktop window and opened a second controller. Screenshots were checked at 1380 × 920 and 390 × 844 CSS pixels. The narrow view is a simulated viewport. |
| Test suite | 46 tests passed on the Mac. The Pi passed 45 with one optional external FFprobe test skipped. Tests include randomized bounded reads, malformed tags, conflicting controllers, derivative/original image separation, mount substitution and rescan rollback. |

### Why an initial browser hash differed

The first test multiplied every floating-point value by 32768. On the 16-bit stereo fixture this shifted 1,274 positive samples by one integer step. The tested decoder maps its positive and negative range differently. A second synthetic FLAC contains all 65,536 signed 16-bit integers. The integration test verifies the conversion on that independent ramp before comparing the edited track with its reference. See the [Chromium fixed-point sample conversion](https://chromium.googlesource.com/chromium/src/+/refs/tags/129.0.6668.75/media/base/audio_sample_types.h).

The browser comparison uses OfflineAudioContext at the source sample rate. It says nothing about an audio device's output, Bluetooth codec, OS mixer, resampling during live playback, effects, or the accuracy of playback hardware. No claim of bit-perfect speaker or DAC output is made.

## Index-only measurements

Each cell contains median and 95th-percentile milliseconds over 40 queries, returning up to 48 items with a changing cursor. These generated databases contain metadata and index rows, with no audio or art blobs. The common term occurs in every title. The selective query is a two-token prefix. The synthetic fixture has uniform album lengths and a limited vocabulary. Measurements use `python3 tools/bench.py` and temporary databases.

| Machine | Rows | Insert seconds | DB MiB | Browse | Common | Selective | Peak process RSS MiB |
|---|---:|---:|---:|---:|---:|---:|---:|
| Mac | 10,000 | 0.59 | 7.4 | 0.27 / 0.28 | 0.45 / 0.50 | 0.22 / 0.31 | 29.4 |
| Mac | 100,000 | 6.19 | 75.4 | 0.27 / 0.28 | 1.95 / 2.30 | 2.15 / 2.38 | 30.4 |
| Mac | 1,000,000 | 64.53 | 754.0 | 0.26 / 0.27 | 18.22 / 20.29 | 18.47 / 20.97 | 40.4 |
| Pi | 10,000 | 0.90 | 7.4 | 0.62 / 0.89 | 1.17 / 1.23 | 0.66 / 0.94 | 20.8 |
| Pi | 100,000 | 10.06 | 75.4 | 0.65 / 0.88 | 6.40 / 6.71 | 6.64 / 7.42 | 21.5 |

A first query materialized every matching row ID. At 100,000 rows on the Mac, its common-query p95 was 24.79 ms. Driving the join from the FTS cursor reduced it to 2.30 ms. Prefix search cost continues to grow. This does not establish capacity for 100 million files.

## Verify native audio and time the FLAC decoder

Run from the trusted repository root with the existing synthetic eight-track fixture. The test build contains these commands. The shipped player has no test decoder dependencies.

```sh
rustc --edition=2021 -O --test src/main.rs -o .local/audio-tests
.local/audio-tests --ignored --exact --nocapture audio_tests::verify_audio
.local/audio-tests --ignored --exact --nocapture audio_tests::benchmark_decode
```

The Rust verifier replaces the previous Python audio checker. It stages only the named fixture files into a disposable directory, indexes them, reassembles the full streams, checks both binary and legacy ranges, and measures lookups. It compares all six FLAC decodes against FFmpeg and, on macOS, afconvert. Run with trusted reference tools installed in their standard locations. The check runs automatically during the Mac source gate when both the fixture directory and FFmpeg are present.

The benchmark uses the same six fixtures, warms each file, then times 21 complete in-memory decodes per file, including parsing, CRC checks and interleaving. Each measured iteration must produce the same frame count and PCM. Output verification and fixture setup are outside the timed region. Report per-file p50 and p95, along with bit depth and rate. Run the independent correctness test before interpreting timings.

For a separate process comparison, feed identical FLAC bytes through stdin and drain stdout concurrently to the same memory sink. Compare all bytes before accepting a result. For 16-bit input the three commands are

```sh
mpx decode-flac
flac -d -s --force-raw-format --endian=little --sign=signed -c -
ffmpeg -hide_banner -v error -nostdin -threads 1 -filter_threads 1 -f flac -i pipe:0 -map 0:a:0 -f s16le pipe:1
```

Use `s24le` for 24-bit input. Preserve the original sample rate and channel layout. Rotate the order between trials. Report the warm-up separately, then collect at least 12 timed trials per file and engine. Record process startup to first pipe output, total wall time, user and system CPU, and peak resident memory. These results include process overhead and tool-specific validation. They do not measure the graphical player, DSP, first sound at a DAC or a direct library-to-library comparison.

## First filter during playback

Run the following from a trusted checkout with the existing eight-track integration fixture, a writable private `.local` directory and stable Rust. Keep this test separate from the metadata-only timing runs.

```sh
rustc --edition=2021 -O --test src/main.rs -o .local/filter-tests
.local/filter-tests --exact scale_tests::cold_facet_with_audio --ignored --nocapture
```

The test scans a temporary copy of one FLAC and adds 99,999 synthetic catalog entries. Two threads share one engine. The first requests the genre counts while the second reads binary ranges and sends the bytes through the native decoder. A pass requires the first decoded PCM write to arrive during the request, the exact catalog count, matching source ranges and equality of PCM digests and sample counts against a separate decode of the original fixture. The reference uses the same decoder. The independent decoder checks above remain necessary.

Record catalog open time separately. The first PCM interval starts just before the stream decoder runs on the open engine. This measures readiness for output. Device buffering, the UI, the OS mixer, network delays and the DAC are outside this test. The OS file cache may already be warm. Repeat with fresh processes and record misses as well as passes.

## Client timing

One completed two-profile run against the Pi measured 327 ms from navigation to first sleeve DOM, 1,400 ms to decoded artwork, 654 ms from the automation's play action to media time progression, 1,135 ms for a remote pause and 1,817 ms for the first download. These include the harness and Wi-Fi path. No microphone or system audio was recorded. The pause delay is an open issue. Polling, background tabs and transferring full-resolution art compete on the same pipe.

A separate local run with the calibrated reference test took 3.67 s wall time, 3.33 s user and 0.74 s system CPU time. The platform time tool reported a maximum resident set size of 454,950,912 bytes for the run. That includes test instrumentation and decoder work. It is not a measurement of an idle client or total memory across every child process.

A later Pi run with the separate playback database and 15-second lease measured 327 ms to shelf DOM, 2,935 ms to decoded artwork, 1,018 ms to media time progression, 218 ms for remote pause and 1,550 ms for verified download. Wall time for the complete test was 17.10 seconds, with 3.67 s user CPU, 0.80 s system CPU and maximum reported RSS 427,720,704 bytes on the client machine. The repeated file verification still matched all eight digests and all six FLAC decodes. This run saw slower network service times, with p95 of 223.34 ms per chunk and 69.97 ms per search over the pipe. Two runs are insufficient to establish a latency improvement. Full-sized artwork was a measurable cost. The Pi now generates 384-pixel previews when possible, while the selected sleeve retains its original image. Six previews weighed 1,300,493 bytes compared with 8,659,184 bytes of source covers, about 85% smaller before transport encoding. This excludes the selected full-size image. A later single run loaded visible art in 1,672 ms and passed the same playback and offline checks. Network variability limits timing comparisons.

## Recovery regressions

The browser suite now interrupts the second range of a download and confirms the device catalog stays empty. It retries, clears the in-memory art cache and verifies the offline image. The second profile pauses with its main button. Both player elements must be paused, avoiding accidental output transfer. A simulated path replacement then serves the second fixture at the first ID. The verified new download coexists with the original locally edited title. These checks passed with the local server and over the Pi pipe. Server tests separately replace a real fixture file at a stable path and check stale digests. In a final repeat run the browser used a deny-all DNS resolution rule. Both the two-process local workflow and the two-profile Pi workflow passed. Twelve server, test and utility source digests matched on the two machines.

## Remaining boundaries

Real source formats, actual collection permissions, mobile devices, physical audio output, WAN performance, battery life, user studies and a durable hosting deployment remain unverified. The user study proposals in [listening research](listening-research.md) have no participants or results yet.
