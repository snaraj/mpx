# MPX on an offline node

[The chart](../deploy/mpx) runs a disposable MPX workspace for a trusted operator.
It renders one Deployment and one NetworkPolicy in the supplied release namespace.
The namespace must already exist. There is no Service, listening port, public
endpoint, RBAC grant, persistent volume or host mount.

## Image and lifecycle

Build locally on the Pi from the local distribution's Python 3.12+ runtime,
standard library and SQLite with FTS5. Place the `mpx/` package under `/app`.
The image must provide `/usr/bin/python3` and `mpx.runtime`. It needs no shell,
package installation at startup, personal media or credentials. Only native
MPX readers are available with this image. External probing and thumbnail tools
are outside this build.

The only chart value is `image`. Supply the exact registry-qualified repository
and lowercase SHA-256 **manifest digest** registered in the node's container
runtime, for example `localhost/mpx@sha256:<64 lowercase hex digits>`. A local
tag or image configuration ID alone is insufficient. With `imagePullPolicy: Never`,
a node missing the exact reference cannot start the pod. Make the image available
on every eligible node or constrain placement externally. Keep previous digests
locally if rollback is needed.

The Deployment requests one replica with a Recreate update strategy. An update
interrupts connections while the old pod is replaced. PID 1 runs
`/usr/bin/python3 -m mpx.runtime` in `/app` and must stay alive without stdin.
Kubernetes runs `/usr/bin/python3 -m mpx.runtime check` every 15 seconds with
a five-second timeout. A failing readiness check marks the pod unready after
three consecutive failures. It does not restart the process. Container restarts
follow process exit. Readiness alone proves neither playable media nor audio fidelity.

| Resource | Request | Limit |
| --- | ---: | ---: |
| CPU | 50m | 500m |
| Memory | 64 MiB | 256 MiB |
| Local ephemeral storage | 64 MiB | 768 MiB |

The container runs as UID and GID 65532 with filesystem group 65532, runtime
default seccomp, all capabilities dropped, privilege escalation disabled and a
read-only root filesystem. Service account token automount is disabled.
Two disk-backed `emptyDir` mounts provide writable application storage.

- `/var/lib/mpx` has a 512 MiB limit shared by staged copies, the catalog,
  SQLite sidecars, artwork and playback state. Keep the index outside the
  staged media subdirectory.
- `/tmp` has a 64 MiB limit for temporary files. Logs also count toward local
  ephemeral storage. Leave headroom for scans and database growth.

These volumes survive a container restart within the same pod. **Pod replacement,
eviction or removal discards the workspace.** Size limits do not reserve space.
Keep originals elsewhere and stage only small expendable samples. A fresh pod
has no baked-in collection. Re-stage and scan after replacement. Never treat
an image rollback as a data restore.

## Trusted pipe

The policy selects only this release's pods and grants no ingress or egress,
including DNS. Isolation requires a policy-enforcing CNI and no overlapping
policies granting traffic. Check the namespace for automatic sidecar injection
and other admission changes before use. NetworkPolicy does not restrict
Kubernetes API access to exec.

Use only the existing trusted host and its authorized `kubectl exec -i` path.
Each connection launches a separate `mpx.runtime serve` process inside the pod.
Use stdin without a TTY so newline-delimited JSON stays intact. The Deployment's
main process remains independent of the connection. Anyone with exec access
can run other commands in the container and access the workspace. Keep that
permission limited to trusted operators.

For example, after staging and indexing a sample, the following is the transport
command for release `trial`. Supply the existing namespace. Readiness, scan and
serve must use the same runtime entry point, with `catalog.sqlite` and
`transport.sqlite` under `/var/lib/mpx`.

```sh
kubectl -n "$NAMESPACE" exec -i deployment/trial-mpx -c mpx -- \
  /usr/bin/python3 -m mpx.runtime serve
```

## Restricted development procedure

1. Confirm a dedicated namespace, authority to run the disposable application,
   matching architecture, and no existing conflicting objects or injected
   sidecars. Check the restricted labels in `deploy/namespace.yaml` with strict
   server-side dry run before applying. Avoid adopting another namespace.
2. Verify the private image and check the digest with the local runtime.
   Register that digest in the node runtime without a registry pull.
   Render `helm template trial deploy/mpx --namespace mpx --set-string "image=$IMAGE"`.
   Run strict server-side dry runs in the target namespace for each object.
   Compare admitted fields against the chart. Stop on rejection or unexpected
   changes. Do not loosen admission, network or credential boundaries.
3. Apply the deny-all policy first. Inspect its selector and rules before
   applying the Deployment. Verify rollout, live pod security fields,
   image identity, token absence and readiness. A policy object alone
   cannot prove data-plane enforcement.
4. Use the [container commands](container.md) to stage a small generated
   sample, scan it and serve the browser tests via the trusted pipe. Confirm
   that a repeat copy transfers no media. Keep original recordings elsewhere.
5. For an approved rollback, render and validate the preceding reviewed
   digest and chart, repeat the same order and re-stage the sample. For an
   initial failed rollout leave the workload stopped and the policy intact.
   Pod recreation removes all disposable test state.

## Offline verification

From the project root, use Bash, Helm, Mike Farah's yq v4 and jq.

```sh
deploy/verify.sh
```

The script lints and renders with synthetic digests, checks the resulting
resources and rejects missing, malformed, tagged and unrecognized inputs.
For strict Kubernetes schema validation, set `KUBECONFORM_SCHEMA_DIR` to the
absolute local path of the target version's standalone-strict JSON schemas
and rerun with kubeconform installed. Without a configured directory the
script reports a skip for development. `make delivery` requires all schemas. A configured directory with missing schemas fails.
No registry, schema download or cluster connection is required.

These checks exercise chart rendering only. They do not establish node image
availability, admission, runtime compatibility, policy enforcement, a successful
rollout or an end-to-end playback session.
