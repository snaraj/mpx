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
integration together. Use local Make, Git, Python 3.12+ with SQLite FTS5, Node,
ShellCheck and Gitleaks with the `dir` subcommand. FFprobe enables an additional
decoder test. Review skips in the unittest output. To reproduce the reference
environment, the initial local versions were Python 3.15.2, Node 26.13.0,
ShellCheck 0.11.0 and Gitleaks 8.30.1.

The gate builds a disposable tree from the exact `PUBLIC` manifest in
`tools/check.py`. It requires a nonempty UTF-8 README and guides for architecture,
CI, listening research, ownership, transfers and verification. Linked inputs
are refused. Review new public files and update the manifest before relying
on coverage. In a Git checkout the manifest must exactly match tracked paths. Never add private files, generated assets or credentials.

Gitleaks scans only those copies using default rules, full redaction and no
inline exceptions. The snapshot has no Git history, credentials, local index,
demo, profiles or repository scanner configuration. This checks working files,
including local edits. It cannot certify other files or commit history.

The same snapshot undergoes Python compilation, Node syntax checks in module
or CommonJS mode, ShellCheck on the launcher, and verbose unittest discovery.
A missing required tool, missing input or failed stage returns nonzero.

## Separate player integration

```sh
make integration
```

Use only the already generated eight-track **synthetic** library described in
the [README](../README.md). Keep it in a real directory at `.local/demo`.
This target never generates music or downloads dependencies. It also requires
FFmpeg, FFprobe, locally installed Playwright and its matching sandboxed
Chromium headless shell. If necessary set `NODE_PATH` to an existing trusted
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
The builder checks the source checksum before extraction. It runs the Python
tests, creates a local OCI archive, verifies the layer and collects a private
inventory before importing into a dedicated containerd test namespace. This
requires a pre-authorized noninteractive containerd operator. The smoke test
checks the UID, effective capabilities, missing transport recovery and a real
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

## Reporting

Check that the reviewed source matches the intended PR revision before and
after the run. Publish the results manually for that revision only. Record
each command, exit status, tool versions, test count and skips. Report an
unrun integration separately. Keep local paths and raw logs private.
