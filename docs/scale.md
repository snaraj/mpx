# Measuring a large MPX library

Run on an idle machine, from a reviewed source tree. These developer tests
generate metadata under a fresh temporary directory and remove it after each
process. They never need a music folder or a server. Keep unrelated workloads
off the machine when collecting a comparison baseline.

## Run

Use macOS or Linux with a local Rust compiler, Python 3 and ample disk and
memory. Start with a single size. The complete matrix is deliberately opt-in.

```sh
mkdir -p .local
rustc --edition=2021 --test -C opt-level=3 src/main.rs -o .local/scale-tests
python3 -IB tools/scale.py .local/scale-tests --rows 100000
python3 -IB tools/scale.py .local/scale-tests --rows 100000 150000 250000 500000 1000000 --trials 3
```

Use a new JSON Lines output file for each revision. Record the source revision,
OS, architecture, compiler, storage class, power mode and other activity.
Use `--lanes catalog` or `--lanes organize` to isolate one workload.
Pass only a trusted local test executable. Run small sizes first on a new host.

The runner keeps memory and disk headroom and stops on a failed trial.
`--cap-mib` defaults to 4096. Linux enforces an address space limit. On macOS
the parent samples RSS about five times per second and can overshoot.
A single trial times out after 15 minutes. A constrained or incomplete trial
is evidence of a limit in that environment. Never extrapolate it into a pass.

## What the numbers mean

Every line is one fresh test process. Each contains user and system seconds,
CPU as a percentage of one logical core, peak resident bytes from wait4,
page faults and wall time including setup and teardown. Phase times are in
milliseconds. Raw interactive samples appear in execution order with median,
nearest-rank p95 and max. Each interactive workload has 31 samples. A single
lifecycle measurement has a null p95. The process total covers all requests,
including assertions and fixture creation. Separate repeated processes are
needed to characterize cold starts. OS caches are left intact.

* **Catalog** writes a real snapshot, opens the Rust engine, requests 200-row
  pages, builds the first shelf, browses all records, searches and filters,
  then replaces the first record and reloads. Check the first sample of
  `first_browse` separately. `first_facet` and `facet_after_reload` include
  lazy index construction. `random_page` uses a repeatable permutation of
  evenly spaced offsets. Warm prefix probes cover groups of 100 and 1,000
  records. Checks include page order, totals, tail searches, tag counts,
  changed offsets and stable identity. Snapshot bytes measure one generation.
* **Organize** builds the isolated metadata index with eleven postings per
  recording. It exercises filtered, missing and high-cardinality requests,
  bulk modification of all rows and reloading the saved overlay. Overlay bytes
  measure the batch edit. This workload has its own data distribution.

Compare the same phase, lane and size on equivalent hardware. Look for growth
in p95, memory per row and rebuild time. Repeat suspect changes at least three
times and compare with the last measured build before attributing the cause.
The [baseline issue](https://github.com/snaraj/mpx/issues/33) records measured
runs and limits. Synthetic engine times exclude real folder scans, metadata
decoding, file transfers, artwork, client rendering and playback.

## Replacing the catalog during playback

A running server loads a new catalog [before it is published](architecture.md#storage-and-search).
To check that, a client read 10 ms of a WAV file every 10 ms from `mpx serve`
while a separate `mpx index` published one more recording. The library had
100,000 recordings. The table shows the longest time without new audio, as the
median and range of the runs.

| System | Loaded by the first request | Loaded before publication | Scan without a change |
| --- | --- | --- | --- |
| Apple M1 Max | 617 ms (607 to 2,195), 5 runs | 20 ms (13 to 206), 5 runs | 14 ms (12 to 44), 5 runs |
| Four-core ARM64 Linux, server and scan limited to half a processor and 256 MiB | 3,206 ms (3,114 to 3,232), 3 runs | 65 ms (64 to 67), 4 runs | 62 ms (55 to 63), 4 runs |

The Mac also did other work, which explains its slowest runs. Every byte was
compared with the file. The scan took 2 seconds longer on the Mac and 6 seconds
longer on the Linux server. Server memory stayed at 84 MiB, because it held two
indexes for a moment before too. Server and scan together peaked at 103 MiB on
Linux.

The web player already holds the current song and the next one. It played on
without a gap in both cases, also with 1,000,000 recordings. The difference is
in what it still has to ask for: playing another song, seeking, searching and
controls, and in clients that read a song while they play it.

## First filter

The first filter builds the metadata index on demand. On Apple silicon Macs
with at least 4,096 recordings and three or more reported logical CPUs, a worker
reads and parses checked frames while the requester indexes the preceding
batch in catalog order. A batch holds up to 64 rows and 64 KiB of serialized
payload. The decoded objects take additional memory. The two threads exchange
batches directly without a queue. A larger frame switches the remaining rows
to serial processing. Other platforms, smaller catalogs, limited or unknown
CPU availability and failed worker creation use the serial path throughout.

Compare `first_facet` and `facet_after_reload` across fresh paired processes.
Include CPU seconds, peak memory, catalog open, replacement search and warm
filter latency. A shorter wait can cost more CPU. Run the separate
`scale_tests::cold_facet_with_audio` check with the synthetic demo to measure
the first decoded samples during filtering. It does not use an audio device.
The playback test defaults to 100,000 recordings. Set `MPX_BENCH_ROWS` to
one of the five sizes above to change it. For example, with the demo in place,

```sh
MPX_BENCH_ROWS=1000000 .local/scale-tests --exact --ignored scale_tests::cold_facet_with_audio --test-threads=1 --nocapture
```

Check that one test passed and `playback_rows` equals the requested count.
The test verifies both the opened catalog and the completed filter count.
The overlap fields measure the time from filter start to first PCM and from
first PCM to filter completion. This separate test does not run through the
memory limits in `tools/scale.py` or change the incremental scan workload.
