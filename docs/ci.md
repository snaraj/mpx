# MPX local checks

Run manually from the repository root on a **trusted, locally reviewed** checkout.
The tests execute code. Never attach these targets to incoming branches, external
contributions, hooks or a self-hosted runner. There are no hosted jobs, automatic installs, inbound triggers or remote runners.
The delivery check explicitly invokes the existing private build transport.
Nothing in this repository grants authority to merge or deploy.

## Required source gate

```sh
make check
```

Use `make ci` to require source checks, the Helm chart and the player
integration together. It runs them [side by side](#side-by-side-tests). Use stable rustc 1.84 or newer, Make, Git, Python 3.12+ with SQLite FTS5, Node,
ShellCheck and Gitleaks with the `dir` subcommand. FFprobe enables an additional
decoder test. Review skips in the unittest output. To reproduce the reference
environment, the initial local versions were Python 3.15.2, Node 26.13.0,
ShellCheck 0.11.0 and Gitleaks 8.30.1.

The gate builds a disposable tree from the exact `PUBLIC` manifest in
`tools/check.py`. It requires a nonempty UTF-8 README and guides for architecture,
CI, recording selection, ownership, transfers and verification. Linked inputs
are refused. Review new public files and update the manifest before relying
on coverage. In a Git checkout the manifest must exactly match tracked paths. Never add private files, generated assets or credentials. The only generated
assets allowed are the icon files that the manifest names one by one. The tests compare
the drawn ones with [their sources](icon.md#change-him).

Gitleaks scans only those copies using default rules, full redaction and no
inline exceptions. The snapshot has no Git history, credentials, local index,
demo, profiles or repository scanner configuration. This checks working files,
including local edits. It cannot certify other files or commit history.

The same snapshot undergoes native compilation, Rust unit tests and synthetic 100,000-track workloads, Python compilation, Node syntax checks in module
or CommonJS mode, ShellCheck on the launcher, and every Python test module.
A missing required tool, missing input or failed stage returns nonzero.

### Native folder host

`make ci` exercises the built executable with `tests/test_local_library.py`.
The same suite can check a native Windows build with Python 3.12 or later
on a fixed local NTFS volume. Use an ordinary account, a trusted checkout
and a local temporary directory. In PowerShell run

```powershell
rustc --edition=2021 -D warnings -O src/main.rs -o mpx.exe
if ($LASTEXITCODE) { throw "Windows build failed" }
$env:MPX_TEST_BINARY = (Resolve-Path .\mpx.exe).Path
python -IB tests/test_local_library.py -v
```

The tests create synthetic recordings and a private index. They exercise a
second process during rescan, stale and removed selections, original bytes
over pipes, hash-bound publication, interrupted setup, separate directories
and hard-link refusal. No audio device or network connection is needed.
Record Windows, a compatibility layer and cross-compilation separately.
The Unix Rust test harness also exercises Unix-only storage and container
operations. Windows flushes staged files and uses write-through renames.
The recovery test simulates interruption before the final rename and does
not establish power-loss behavior.

#### Can the selected recording still be read?

A search can return a saved catalog entry after a volume disappears. To
check the source, request a short `read_binary` range with the selected
track ID and SHA-256. Verify the frame length, bytes and trailer against
a known fixture. If MPX reports `missing`, `unavailable` or `changed`,
discard that read. Reconnect the original source and check again before
resuming. A matching folder or volume name does not establish identity.

On macOS or Linux, build the host and run the same synthetic suite from
the repository root. Use the PowerShell commands above on Windows.

```sh
make native
MPX_TEST_BINARY="$PWD/.local/mpx-native" python3 -IB tests/test_local_library.py -v
```

The disconnect case enqueues a recording, moves the source aside and puts
a different folder with an equal-length recording at the same path. It
checks the catalog, queue and actual bytes before and after restoring the
original. This models disconnection on one filesystem. It cannot qualify
a physical drive, read-only mount or network share.

| Native folder host | Storage contract | Separate qualification |
| --- | --- | --- |
| macOS and Linux | Unix directory handles, device and inode identity, file timestamps and length. Keep the private index on writable storage outside the media. | Test each fixed disk, removable disk, read-only mount and network filesystem separately. A remount can change the recorded identity. |
| Windows | A disk-letter root must report fixed storage. Handles pin directories and file identity includes volume and file index. The test target is local NTFS. | UNC paths, mapped network drives and drive types reported as removable are refused. A USB connection alone does not determine the drive type. |
| iOS and Android | No native folder server in this suite. | Client playback does not establish server support. |

For a mount trial, use disposable synthetic media only. Record OS, native
build revision, filesystem, access mode and fixture digest. Time the first
and repeat index, first page and verified range separately. Eject the test
volume, check browsing and read refusal, then attach a different test volume
with the same name and check again. Restore the original and verify its
bytes or record an identity refusal. Compare source contents, catalog bytes
and queue after every change. Keep unavailable conditions explicit and
record mounted images separately from physical media. Keep one `serve`
process open through this sequence too. Read a range before eject, repeat
it on the replacement and confirm that a warm cache still refuses changed
bytes. Test full and deferred scans. See [storage and search](architecture.md#storage-and-search)
for how whole-second timestamps affect these checks.

### Native build concurrency

After the manifest, scan and compiler input audit, `make check` can compile the
Rust test harness and player together. macOS also builds a separate test harness
with the temporary import launcher binding. Only that build receives
`MPX_NATIVE_IMPORT`. Each compiler has a separate home, scratch directory and
output. They read the same staged source and can finish in any order. A failed
compiler or missing output stops the gate after workers join. All builds must
succeed before the first test runs. The harness keeps Rust test invocations,
audio and scale runs and import checks in their existing sequence. No compiler
or native test deadline changes.

`MPX_CHECK_JOBS` accepts `auto` (default), `1`, `2` or `3`. Use `MPX_CHECK_JOBS=1 make check`
for serial builds. The other numbers cap concurrency. The gate reports the
requested setting, logical CPU count, memory estimate and actual worker count.
It budgets two logical CPUs and 2 GiB per compiler after reserving 1 GiB, with
at least one worker and at most one per target. These estimates limit concurrent
compiler processes. Rust can use internal threads and memory usage can change
during a build. The compiler lookup has a 30-second timeout. Each compiler
invocation has a ten-minute timeout from its own start. A timeout fails the
batch. The gate waits for other running compilers before removing scratch
files and never runs tests against a partial batch.

macOS requires normal memory pressure. `vm_stat` reports free and speculative
pages separately, so the gate adds those two counts before converting to MiB.
Both fields must be valid, including when either count is zero. Inactive pages
are excluded. Linux uses CPU affinity and `MemAvailable`, bounded by visible
cgroup v2 CPU quotas and remaining memory limits. Unknown capacity, unavailable
probes, malformed limits or elevated macOS pressure select one worker. The
integration build always runs singly.

Run the focused tests with `python3 -B -m unittest -v tests.test_check`.
For paired native compile measurements, alternate these commands on an idle
machine with the same revision and toolchain.

```sh
MPX_CHECK_JOBS=auto python3 -IB tools/check.py --time-native serial-first
MPX_CHECK_JOBS=auto python3 -IB tools/check.py --time-native serial-last
```

Each invocation audits one snapshot, resolves the compiler once and builds
every native target twice, once serially and once with the selected limit.
Both batches discard their outputs. Record both worker counts and compare
`Native batch` wall times within each pair. These include scratch setup and
cleanup and exclude the audit, compiler selection and capacity probes. A pair
with one worker in both arms only measures serial variation. Timing mode runs
no tests and cannot establish a passing gate.

### Side-by-side tests

After the native tests, the gate runs one process per Python test module. In
`make ci` the chart and the player suites run next to them, each with its own
index, queue and browser. Steps that depend on each other share a lane and keep
their order. Every step prints its name, result, time and complete output in one
piece. The first failure stops further steps and fails the gate after the
running ones end. Steps keep their deadlines. In the browser suites a page load,
click or wait counts as a hang after 30 seconds. Limits that are part of a check,
such as an expiring lease, are set where they are checked. The two browser engines of the
sound suite now have two minutes each instead of two minutes together.

A lane needs about one processor and 1 GiB. The gate starts at most one lane
for every two logical CPUs and keeps 1 GiB free. Lanes are let in one at a
time: when three processors are idle, when no other lane is running, or ten
seconds after the lane before. A busy machine so spreads the starts, which
keeps the sound tests on time and leaves room for other work. Compilers run at
a lower priority, so a build does not take processors from another gate's
tests. `MPX_CHECK_JOBS` caps the lanes too. `MPX_CHECK_JOBS=1 make ci` runs
every step alone.

On macOS the lanes use the kernel's own figure for available memory, which
includes the file cache it can give back. The compilers keep the stricter count
of free pages. Under memory pressure both run one at a time.

Tests belong in `tests/test*.py`. The gate refuses tests in a package, because
its lanes would not run them.

## Separate player integration

```sh
make integration
```

Use only the already generated eight-track **synthetic** library described in
the [README](../README.md). Keep it in a real directory at `.local/demo`.
This target never generates music or downloads dependencies. It also requires
FFmpeg, FFprobe, locally installed Playwright and its matching sandboxed
Chromium headless shell. On macOS the device storage checks also require
the matching WebKit browser for persistent profile restarts. If necessary set `NODE_PATH` to an existing trusted
absolute module directory and `PLAYWRIGHT_BROWSERS_PATH` to the local cache.

A fresh temporary index and queue serve two local clients over stdio. Browser
requests are handled by the player bridge. The test exercises search, playback,
remote controls, interrupted downloads, offline editing, PCM comparisons,
reconnection and replacement versions. Screenshots and databases stay in the
temporary directory. The normal library, queue and player profiles are unused.
Missing prerequisites or a failed browser run fail this target independently.

## Private delivery gate

Once the change is reviewed locally, use a clean feature branch and the same
prerequisites as `make ci`. Set these inputs outside the repository.

| Input | Meaning |
|---|---|
| `MPX_BASE`, `MPX_HEAD` | Full base and reviewed head commit IDs, with the latter checked out. |
| `MPX_SIGNERS` | Absolute path to the trusted SSH allowed-signers file. |
| `MPX_TRANSPORT` | Absolute path to the existing trusted operator transport. It accepts `run` followed by one command string and preserves binary stdin. |
| `KUBECONFORM_SCHEMA_DIR` | Absolute path to trusted standalone-strict schemas for the target Kubernetes version. |
| `NODE_PATH` | Existing Playwright installation if required. |

Run `make delivery`. This requires signed outgoing commits, a redacted
history scan, clean tracked inputs, all three Kubernetes schemas, source
and player tests, then a fresh verified Git archive on a private ARM64 builder.
The builder checks the source checksum before extraction. It runs Rust unit,
scale and resident lifecycle tests. A separate command-line build in that
same staging directory gives the import, migration and recovery suites the
native executable they need. The builder runs the Python reference suite,
creates a local OCI archive, verifies the layer and collects a private
inventory before importing into a dedicated containerd test namespace. This
requires a pre-authorized noninteractive containerd operator. The smoke test
checks the UID, effective capabilities, missing catalog handling and a real
stdio request. Any failed stage stops promotion. The staging directory contains
the private archive, image and evidence. Keep those artifacts off GitHub.

## Review and promotion

1. Report the exact SHA and results to the private PR as local checks. Have an
   independent reviewer examine new parsers, credentials and deployment scope.
   Resolve blockers on the pushed revision and rerun the gate on each revision.
2. Check the PR base, head, review and status again before owner-authorized
   merge. Require the merge tree to match the checked tree for promotion.
3. Promote only the verified manifest digest, never an unreviewed rebuild.
   Follow the [restricted development procedure](cluster.md). Record admission,
   rollout, playback and rollback evidence separately. No public release,
   persistent deployment or production reconciliation is implied.

## Optional local gate timing

Use this only for a trusted checkout that is already eligible to run the
entire gate above. Keep the log and JSON private. Set `PRIVATE` to an
existing private directory outside both repositories. Use a fresh directory for
each run. The subshell refuses to overwrite a prior report. No result is
uploaded or reused.

```sh
(
  umask 077
  set -C
  python3 -IB tools/gate_clock.py delivery "$PRIVATE/delivery.log" > "$PRIVATE/delivery.json"
)
```

For the Client equivalent, run the next command **from the Client root**.
Set `SERVER` to the trusted server checkout. The full Client gate plays
two short test signals. Check the local console and idle output first.
Do not start if the route is busy or uncertain.

```sh
(
  umask 077
  set -C
  python3 -IB "$SERVER/tools/gate_clock.py" verify "$PRIVATE/client.log" > "$PRIVATE/client.json"
)
```

The optional argument `--lock-fd 3` waits on a cooperative Unix file lock
on a regular file opened by the caller, for example with `3<"$QUEUE"` for an existing
queue file. Use one lock only. A null wait means admission was outside
the observer. Compare `MPX_CHECK_JOBS=1` with the usual setting at the same
revision, on the same machine, reversing order on a second pair. Check
the actual test counts, skips, worker counts and artifacts in both logs.

- Keep make's exit status. Every timing boundary is informational. Missing,
  repeated or out-of-order boundaries and failed lanes invalidate the
  corresponding comparison.
  Never publish a check from the JSON. An interruption can leave no report.
- `initial_ns` plus the non-overlapping span lengths equals `elapsed_ns`.
  These are local monotonic log receipt times sampled every 20 ms. Output
  buffering, transport and host contention add uncertainty. Client snapshot
  and source checks share one span. Parallel tests share a wall interval.
  `overlapping_steps` holds receipt time, reported duration in ns (rounded
  to tenths of a second) and success. Do not sum it into wall time.
  `workers` records a reported batch limit. A null value means the
  observer had no count. For Client record the lane limit separately
  from the tested scheduler and local processor count. It can differ
  from how many jobs were running at one time.
- The transport interval includes setup, archive streaming and receipt.
  Remote markers bound validation, compilation, tests, image and smoke
  checks as observed here. They cannot measure remote CPU. Local child
  CPU seconds and block operations cover the full job. Zero block counts
  do not prove that no I/O occurred. Status publication is outside make.
- Use an independent stopwatch around the same invocation. Include lock
  wait and observer startup in that comparison. To remove instrumentation,
  run the ordinary make target with `MPX_STAGE_CLOCK` unset.

## Reporting

Check that the reviewed source matches the intended PR revision before and
after the run. Publish the results manually for that revision only. Record
each command, exit status, tool versions, test count and skips. Report an
unrun integration separately. Keep local paths and raw logs private.

## Private development delivery from Git

1. Run the delivery gate on a clean signed source commit. The build verifies
   the exact archive, starts the image's resident server and checks a request
   through the socket proxy. Keep the staged directory private.
2. Record that full source commit, the verified image reference, the SHA-256
   of the image tar and the SHA-256 of the unmodified Helm output in
   `deploy/library.json` as `source`, `image`, `archive` and `manifest`.
   Render with `helm template library deploy/mpx --namespace mpx --set-string storage=library --set-string image="$IMAGE"`.
   For [optional summaries](observability.md), add `--set-string observability.mode=summary`
   when rendering and `"observability": "summary"` in the pin. Omit both by default.
   Sign the pin as a separate commit changing just that file. Review both commits.
   Run `make ci` again on the pin. A source change requires a new build and pin.
3. Set `MPX_HEAD` to the approved signed **pin commit**. The checked-out tree
   must be identical, including after a merge. Retain the trusted signer and
   transport variables. Run `make admission` to verify signatures, bindings,
   ownership and server-side dry runs. Use `make deploy-library` to promote
   the exact verified archive, apply and verify the policy before the Deployment,
   wait for rollout and check the resident server. Promotion needs the existing
   noninteractive containerd operator. No image is pushed to a registry.
4. `make reconcile` repeats this process without importing an image.
   `make watch` repeats reconciliation every two minutes while the operator
   keeps it running. It exits on failures or checkout changes. This is a
   private development workflow driven by an approved local Git tree. It never
   pulls or executes remote branches. It is independent of hosted CI and
   does not install or take ownership from Flux. Production Flux activation
   needs an independently reviewed source accessible without credentials.

Before an upgrade, use SQLite's online backup API on each catalog and transport
database to a private destination, check integrity and rehearse restoration on
copies. Keep the original image and pin. Roll back with the preceding approved
checkout and pin only if schema compatible. Otherwise stop the rollout and
restore to separate claims. Never delete the retained files as a rollback step.

### Private operator prerequisites

Set `MPX_STORAGE_FILE` to the absolute path of a regular, operator-owned JSON
file with mode 0600 outside Git. Record the intended node name in `node`, the
node's hostname label in `hostname`, and the existing local storage class name
in `class`. Each of `mpx-media` and `mpx-catalog` holds a three-element array
of the verified physical directory, PV UID and PVC UID. Obtain these only after
checking physical paths, ownership, available capacity, separate roots and
bindings on the target. Never generate the policy from unchecked live objects.
A new binding requires a fresh independent verification.

The sole operator machine serializes promotion and reconciliation with a
per-user OS lock. Before writing, it rejects competing policy selectors and
foreign ownership of workload fields. During rollout it verifies the running
Pod through its ReplicaSet, full container specification, security context,
mounts, placement and digest. A failed post-check stops the operator. Inspect
the workload immediately and restore the previous verified state if required.

## Portable and storage validation

Add the standalone strict PVC schema `persistentvolumeclaim-v1.json` to the
trusted local schema directory. The optional storage chart renders and checks
four combinations of static and dynamic claims without provisioning anything.
The development reconciler continues to require the explicitly verified static
local volumes. The companion chart supports independent installations.

The browser suite builds the standalone HTML and tests file and directory
selection, artwork, search, queueing, playback, narrow layouts and the absence
of external requests. Its self-contained player has no remote controls or
hosted handoff. The portable suite also tests a device-local saved collection. Desktop tests cover the separate indexed launcher. Use
actual devices before declaring Windows, mobile or codec compatibility.

## Distribution

Use the [private preview workflow](release.md) to package the exact tested revision. The Mac integration suite checks the collection controls in Chromium and WebKit from 320 to 1440 pixels. It also runs the [recovery rehearsal](recovery.md) against an isolated catalog. Android source checks run on every platform. The actual APK build is explicitly opt-in and recorded separately.
