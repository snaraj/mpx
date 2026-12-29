# MPX on an offline node

[The chart](../deploy/mpx) runs one MPX server for trusted operators. It renders
one Deployment and one deny-all NetworkPolicy in an existing namespace. It
creates no PV, PVC, Service, port, host mount, credential or RBAC grant.
Playback uses the existing authorized exec path.

## Select storage

The chart accepts `image`, `storage` and an optional [summary mode](observability.md).
Omitting `storage` selects
`disposable`. Set exactly `storage=library` to serve a persistent collection.
Claim names and mount paths are fixed.

| Volume | Container path | Default disposable trial | Library |
| --- | --- | --- | --- |
| `state` | `/var/lib/mpx` | Writable 512 MiB `emptyDir` | Writable existing claim `mpx-catalog` |
| `media` | `/var/lib/mpx/media` | Under `disposable/` in `state` | Read-only existing claim `mpx-media` |
| `tmp` | `/tmp` | Writable 64 MiB `emptyDir` | Writable 64 MiB `emptyDir` |

In **disposable mode**, the chart sets `MPX_DISPOSABLE=1`. The process creates
a private `disposable/` child on the writable mount. Its media path is
`/var/lib/mpx/disposable/media`. Stage only expendable samples in the media directory.
The files, catalog, artwork and playback state share the 512 MiB limit. They
survive a container restart in the same pod. Pod replacement, eviction or
removal discards them. Stage and scan again after replacement.

In **library mode**, provision two distinct, bound claims in the release
namespace before rollout. Both must be mountable on the same eligible node.

- `mpx-catalog` holds `library.mpx`, artwork, digest cache, queue, tag overrides and
  other writable state directly under `/var/lib/mpx`. Use storage with atomic
  rename, advisory locks, directory sync and space for growth. Reserve an empty `media/` mount point.
  Files already in that subdirectory are hidden while the media claim is mounted.
  Keep a single writer. Never attach another MPX release to the same catalog.
- `mpx-media` exposes the collection root directly at `/var/lib/mpx/media`.
  The PVC reference and the container mount both specify `readOnly: true`.
  Put recordings and artwork on that volume through the authorized external
  library workflow. Do not run the transfer receiver against the read-only
  mount. Rescan after changes.
- Prepare ownership and permissions before mounting. UID/GID 65532 needs
  write access to the catalog, directory traversal and read access to media.
  The pod sets `fsGroup: 65532` and `fsGroupChangePolicy: OnRootMismatch`.
  On volumes where the kubelet handles group ownership, matching root permissions
  avoid a recursive change. A mismatch can trigger one. Confirm the storage
  driver's behavior and prepare both roots before attaching a large collection.

Claim contents survive pod replacement while the underlying storage remains
available. Keep independent backups. Switching modes replaces the pod and
does not copy, migrate or back up data. A missing claim prevents the library
pod from mounting. There is no fallback to disposable storage.

## Image and lifecycle

Use a [verified image](container.md) containing the static Rust program at
`/app/mpx`. For an existing SQLite library, stop imports and playback and
back up both databases and their sidecars consistently. Use the reviewed
`tools/migrate.py` in the old environment before replacing the image.

```sh
cd /var/lib/mpx
python3 -IB /path/to/migrate.py "$PWD/catalog.sqlite" "$PWD/transport.sqlite" "$PWD"
```

Keep the export private. The new program validates the root, imports
the identity map and queue and builds a separate snapshot. On first migrated startup, hashes are deferred until
preparation. An explicit full scan computes any remaining unverified digests.
The native scanner ignores checksums supplied in the export. Check counts,
representative file hashes, queue and edits before retiring any backup.
Rollback retains the old databases but does not replay new native edits.

Supply the exact registry-qualified repository and lowercase SHA-256 **manifest
digest** registered in the node runtime, for example
`localhost/mpx@sha256:<64 lowercase hex digits>`. A tag or configuration ID
alone is insufficient. With `imagePullPolicy: Never`, every eligible node needs
the exact image locally. Retain the preceding verified digest for rollback.

The Deployment uses one replica and the Recreate strategy. Updates interrupt
connections. PID 1 runs `/app/mpx` in `/app` without
stdin. Readiness runs `/app/mpx health` every 15 seconds
with a five-second timeout. Three consecutive failures mark the pod unready.
This probe does not restart the process or establish media availability or
audio fidelity.

| Resource | Request | Limit |
| --- | ---: | ---: |
| CPU | 50m | 500m |
| Memory | 64 MiB | 256 MiB |
| Local ephemeral storage | 64 MiB | 768 MiB |

The container runs as UID and GID 65532 with runtime default seccomp, all
capabilities dropped, privilege escalation disabled and a read-only root
filesystem. Service account token automount and service links are disabled.
Temporary files and logs consume ephemeral storage in both modes.

## Render and roll out

Set `NAMESPACE` to the dedicated existing namespace and `IMAGE` to the verified
reference. Choose one render for the example release `trial`. Rendering alone
makes no cluster changes.

```sh
# Disposable trial, the default
helm template trial deploy/mpx --namespace "$NAMESPACE" --set-string "image=$IMAGE"

# Persistent catalog and read-only media
helm template trial deploy/mpx --namespace "$NAMESPACE" --set-string "image=$IMAGE" \
  --set-string storage=library
```

1. Verify restricted namespace labels against `deploy/namespace.yaml`, image
   architecture, node placement and storage prerequisites. Check for conflicting
   resources, injected sidecars or overlapping policies that grant traffic.
2. Run strict server-side dry runs for the selected resources. Compare admitted
   fields to the rendered chart. Stop on rejection or unexpected changes.
   Keep admission, network and credential boundaries intact.
3. Apply the deny-all policy first, inspect its selector and rules, then apply
   the Deployment. The policy selects only this release's pods and grants no
   ingress or egress, including DNS. Confirm enforcement separately. A policy
   object alone cannot prove data-plane isolation.
4. Verify rollout, actual image identity, security settings, absence of a token,
   readiness and the expected mounts. In library mode confirm the media mount
   is read-only without attempting writes to the collection. Verify a known
   recording after scanning. Check catalog continuity on the next pod replacement.
5. For rollback validate the preceding reviewed digest and chart against the
   same storage mode and catalog format before rollout. Leave the policy intact.
   Image rollback cannot restore data or undo a database migration.

## Rescan and playback

For the example release `trial`, run a rescan after staging a disposable sample
or updating the pre-provisioned collection. Both modes use the same paths.

```sh
kubectl -n "$NAMESPACE" exec deployment/trial-mpx -c mpx -- \
  /app/mpx scan
```

With a changed library the command also waits until the running server has loaded
the new catalog, about 6 seconds for 100,000 recordings at the default limits.
Playback and controls continue meanwhile.

Use this playback transport from the existing trusted host. Each client runs
`proxy` to reach the server managed by PID 1. Pass stdin without a TTY to
preserve newline-delimited JSON.

```sh
kubectl -n "$NAMESPACE" exec -i deployment/trial-mpx -c mpx -- \
  /app/mpx proxy
```

NetworkPolicy does not restrict API access to exec. Keep that permission with
trusted operators because it also permits other commands inside the container.

## Offline verification

Run from the project root with Bash, Helm, Mike Farah's yq v4 and jq.

```sh
bash deploy/verify.sh
```

The script runs strict Helm lint and checks the complete rendered contracts
for the default and library variants. It compares explicit disposable mode to
the default and rejects missing or malformed image digests, unsupported modes,
arbitrary claim names and other overrides.

For strict Kubernetes schema checks, set `KUBECONFORM_SCHEMA_DIR` to an absolute
path containing the target version's trusted standalone-strict schemas and
run `MPX_REQUIRE_SCHEMA=1 bash deploy/verify.sh` with kubeconform installed.
The script checks the namespace and both variants offline. Missing schemas
fail the required gate. Development runs without a configured directory report
the skip. These checks cannot establish live admission, successful volume
mounts, policy enforcement, readiness or end-to-end playback.

## Server logs

See [optional monitoring](observability.md) for bounded aggregate snapshots,
OpenMetrics conversion and dashboard examples. Normal logs work without it.

Follow the retained library directly. The following commands are read-only.

```sh
kubectl -n mpx logs -f deployment/library-mpx -c mpx --tail=25
kubectl -n mpx logs deployment/library-mpx -c mpx --since=10m | jq -c 'select(.event=="summary" or .event=="error")'
```

The resident process writes JSON lines to standard error. At startup look for
`startup`, `index_start`, `index_complete` and `ready`. Check `catalog_count`
and indexing time before troubleshooting the player. Client connections,
playback controls and failures have separate events. Check the `stage` and
`error` classification for failures. A periodic `summary` reports health and
cumulative counters including active sessions, reads, delivered audio bytes,
controls and errors. Counters restart when the process restarts. Repeated
events may be suppressed for ten seconds. Routine polls and successful
readiness probes should not flood the log.

A rescan invoked through exec sends its own diagnostics to that operator.
The server's next summary reflects the new library size. Client delivery
proves that audio bytes were requested. It cannot prove that a speaker
produced sound. Check the [Mac player log](macos.md) for client events.
Never add raw commands, requests, file paths, tag values or per-track
identifiers to shared logs.
