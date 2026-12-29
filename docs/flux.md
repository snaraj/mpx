# Opt-in reconciliation of the offline library

The default remains [signed local delivery](ci.md). `make watch` holds a
workstation lock and reconciles every two minutes while that process lives.
The lock cannot fence a cluster controller. This alternative uses one existing
Flux installation and a dedicated, already authorized GitRepository. It
reconciles one immutable release every two minutes. New commits, builds and
tags never select the next release automatically.

**No bootstrap or activation is included.** If the source cannot already
supply the reviewed artifact without new access, credentials, network paths
or cost, stay on local reconciliation. Require Flux APIs
`source.toolkit.fluxcd.io/v1` and `kustomize.toolkit.fluxcd.io/v1` with
`deletionPolicy: Orphan` support. The controller and GitRepository share an
existing control namespace. Require an existing restricted impersonation
service account, authority limited to the reviewed workload, and no new
grants in `mpx`. Stop if those conditions cannot coexist. Keep production
activation subject to [separate review](threat-model.md).

## Approval and staging

[Optional resident monitoring](observability.md) must be selected in the
approved pin and exact rendered manifest together. Omit the setting to
preserve the original deployment. A summary-enabled controller records
`mpx.local/observability: summary` for independent rollback verification.

1. Keep the signed source, delivery, independent review, pin-only child
   commit and CI gates in [the delivery procedure](ci.md). Before approving
   any plan require `deploy/reconcile.py`'s `verify_git` and `render` checks
   on the matching clean tree with the trusted signer policy. Record the
   exact pin file hash and the independently authenticated Git archive hash
   from delivery. A changed source requires a new build. Retain the previous
   approved pin, verified stage and bundle privately.
2. Require the existing admission and [storage checks](cluster.md), backups,
   catalog compatibility and a verified, already enforced deny-all policy
   **before** the Deployment can reconcile. Flux apply order cannot ensure
   policy-first bootstrap. For the initial handoff use the already verified
   running release unchanged. Never use this plan to create missing storage
   or to adopt foreign resources.
3. Keep the exact verified ARM64 stage with `source.tar`, `image.tar` and
   `smoke.ok`. Require the existing promotion checks for `mpx-dev`, the local
   import into `k8s.io` and CRI digest inspection on the sole eligible bound
   node. For later releases arrange a separately authorized **image-only**
   staging step equivalent to `promote`. `make deploy-library` also writes
   the workload and cannot be used under Flux. If staging is unavailable,
   stop. Retain and recheck the rollback image against garbage collection.
4. Freeze deployment changes. Stop local watches and scheduled runs, drain
   in-flight operations and prohibit all other writers across workstations.
   For upgrades suspend the existing Flux Kustomization and wait for it to
   become idle too. Verify actual managed fields, selectors and ownership.
   Require successful server-side dry runs under the intended identity,
   comparing both admitted resources with the signed render. Do not grant
   authority, force a conflict or delete/recreate resources to get past a
   refusal. `force: false` prevents forced replacement. It does not fence
   another server-side apply manager.

An independent operator approves the SHA-256 of a fresh, private UTF-8 JSON
record over these checks. Supply that digest independently of the candidate
stage. Never derive approval from the candidate itself. The offline tool
checks bytes and consistency. It cannot authenticate an operator, verify Git
signatures itself, detect stale observations or prove live admission.
Missing, changed or stale evidence invalidates the approval.

| Record field | Reviewed value |
| --- | --- |
| `pinCommit`, `pinSha256`, `sourceSha256` | Full signed pin commit ID, SHA-256 of exact `deploy/library.json` bytes and SHA-256 of signed source tar |
| `namespace`, `sourceName`, `serviceAccountName` | Existing control namespace, GitRepository and dedicated non-default impersonation account |
| `evidence` | Reduced observations below, all for this release and node |

Use the synthetic `evidence()` fixture in [the tests](../tests/test_flux_plan.py)
for the exact shape. Keep records and observations private. Use consistent
opaque aliases for private identities and disjoint placeholder roots only
after comparing the original values using the trusted storage policy.
Exclude credentials, access details and unrelated inventory.

- `namespace` has the active phase and restricted enforcement label.
  `services`, `roleBindings` and `writers` must all be empty. `owners` maps
  `NetworkPolicy` and `Deployment` to their complete lists of spec apply
  managers. Require the same sole manager on both, `mpx-development` before
  handoff or `kustomize-controller` after. Reject owner references, unexpected
  updates or another Flux owner. Check any Flux tracking labels against the
  exact controller before omitting them from the projection.
- `networkPolicies` contains only the existing `mpx/library-mpx` policy with
  API version, kind, name, namespace, app labels and full spec. Normalize
  omitted empty ingress and egress lists to `[]`. Set `policyEnforced` to
  true only after independent enforcement verification. `admittedManifest`
  holds the signed Helm SHA-256 after both admission comparisons pass.
- `storage` uses the approved `storage_inputs()` profile shape. `claims` and
  `volumes` map each fixed name to the observed PVC and PV fields used by
  `binding()`, including metadata identities and phases. Both require static
  retained filesystem bindings. Media uses ReadOnlyMany, catalog uses
  ReadWriteOnce. The optional storage chart has different defaults.
- `node` identifies the verified bound node. `mpxDev` and `k8s` each give
  the observed full digest reference. `repoDigests` is the CRI digest list.

## Generate and check offline

Run with Python 3.12+ from reviewed local sources. Only `--write` creates
files. Use a fresh private destination outside any reconciled tree. Discard
a partial output on failure.

```sh
python3 -IBS tests/test_flux_plan.py -v

# Bash variables hold approved local paths and independently approved hashes.
inputs=(--approval "$REVIEW" --approved-sha256 "$REVIEW_SHA256"
        --pin "$PIN" --stage "$STAGE")
python3 -IBS tools/flux_plan.py "${inputs[@]}"
python3 -IBS tools/flux_plan.py "${inputs[@]}" --write "$NEW_DIRECTORY"
```

The tool validates the strict pin, source archive and revision, smoke marker,
OCI descriptors, input hashes, layer and static ARM64 executable. It uses
the existing offline verifier without rebuilding or running the image.
[The static template](../deploy/flux/library.yaml.in) substitutes only the
verified digest and the two release annotations from the verified image.
Its output must hash identically to the signed Helm render.
A chart contract change requires independent review of the template and
its checksum. The generated tree contains exactly three files.

- `controller.json` is a **suspended** Flux Kustomization outside the applied
  path. It disables pruning and forced recreation, orphans resources on
  deletion and waits for the Deployment through an explicit health check.
- `mpx/<manifest-sha256>/kustomization.yaml` is a local resource list.
  `library.yaml` beside it contains only the deny-all NetworkPolicy and
  one Recreate Deployment using `imagePullPolicy: Never`. Both claims are
  references only. No Helm controller, substitution, remote base, namespace,
  storage, Service, access grant or source object is generated.

Review the resulting files and the actual Kustomize build against the signed
render. Keep `controller.json` private, outside the composition repository.
Separately approve only the two files under `mpx/<manifest-sha256>/` in the
authorized source. Require a dedicated
GitRepository fixed to the full reviewed **bundle repository commit**. The
planner rejects either the MPX source or pin commit as the bundle revision.
Keep the controller suspended throughout.
Independently verify artifact provenance and compare a local materialization
of that exact artifact. Require a sparse checkout containing only the selected
digest directory under `mpx/`. Do not add a local copy of the controller to
the materialization. The verifier regenerates it from the approved inputs
and compares the live controller separately when checking rollout evidence.

```sh
check=(--check "$ARTIFACT_ROOT" --source-status "$SOURCE_STATUS"
       --revision "$APPROVED_BUNDLE_COMMIT")
python3 -IBS tools/flux_plan.py "${inputs[@]}" "${check[@]}"
```

`SOURCE_STATUS` is a reduced GitRepository JSON observation. Include API
version, kind, metadata name, namespace, generation and any deletion timestamp,
`spec` containing only `ref.commit` and `suspend` (materialize false if
omitted), and status with observed generation, conditions and
`artifact.revision` of `sha1:<commit>`. Reject moving refs, source composition,
unapproved transforms and any ambiguity before reducing. A Flux
Kustomization cannot itself pin a GitRepository revision. Protect source
configuration and the artifact path against independent changes.

## Handoff, readiness and rollback

Only a separate authorized change may place the suspended controller,
transfer ownership and resume it. Keep one controller identity across
releases. Verify that the old writer cannot restart, no other manager
can mutate either resource, and policy, admission, storage, image residency
and evidence are still current. Stop on any conflict. Preserve the policy
during transfer. Maintain independent checks of policy enforcement and
bindings throughout operation. Flux alone cannot guard drift in those
external prerequisites.

Require the current Flux generation Ready at the approved revision, one
updated available replica, and the [running workload checks](cluster.md).
Repeat `verify_running` and `verify_resident` through the authorized operator
path, including actual node, admitted pod spec, ownership, mount flags,
digest, health and the bounded empty proxy search. Confirm representative
playback separately. The optional offline comparison accepts reduced
observations from those checks.

```sh
python3 -IBS tools/flux_plan.py "${inputs[@]}" "${check[@]}" --rollout "$ROLLOUT"
```

`ROLLOUT` contains `controller` (resumed Kustomization with status),
`deployment` (metadata, status and template environment), `replicaSets` and `pods` arrays with
ownership metadata, integer `healthExit` and the decoded `proxy` response.
Include the observed `mpx.local/version` annotation on both Deployment
and pod. Preserve any ReplicaSet deletion timestamp. The owning ReplicaSet must be
live. Include pod `spec.nodeName` using the same alias as the approved
`evidence.storage.node`, plus pod phase, conditions and container statuses.
Supply the complete `containers` arrays for `deployment.spec.template.spec`
and `pod.spec` with container name, literal environment and any `envFrom`
retained. The projected runtime must have exactly the approved environment.
Never include secret values in evidence. If unexpected variables or a
reference are present, stop the check and investigate locally.
The pod must be Running with exactly one `Ready` condition set to `"True"`
and a ready MPX container. See the synthetic readiness test. A successful
comparison only corroborates that snapshot. No command here contacts a cluster.

On failure suspend and drain Flux, keep the deny-all policy and both retained
claims intact, and preserve diagnostics privately. Check backup restoration
and catalog compatibility. Reverify the previous signed pin and stage,
restage its exact digest if needed, collect fresh approval and repeat the
same plan, source and readiness checks for the previous approved bundle.
Never retag, use rollout undo behind Flux, or assume a code rollback restores
edits or reverses a migration. To return to local operation, first retire
Flux reconciliation without pruning and verify it cannot resume. Require
a separately reviewed ownership transfer satisfying `reconcile.py`'s strict
`owner()` checks before restarting any local writer.

## Verified rollback

Use a fresh approval for the previously successful signed release. Keep
the same controller and both existing Flux-managed resources. Suspend and
drain reconciliation, fence all other writers and stop the workload under
the approved maintenance procedure. Keep enforcement and retained bindings
intact. Capture the **current** library and perform the [isolated recovery
rehearsal](recovery.md). Verify the target binary against a second copy.
Stop on incompatible state, including unsupported playlist or cursor data.
The release numbers alone establish no downgrade compatibility.

Recheck the target's signatures, Helm output, admission, local image import,
CRI residency and exact bindings as above. Under separate authorization
while suspended, pin the dedicated source back to the approved bundle and
verify its artifact. Set `inputs` and `check` above to this **target**, with
its fresh approval and source status. Keep the current suspended controller
observation from before changing its path. Obtain independent approval of
the SHA-256 of a private JSON decision with exactly these fields.

| Field | Required evidence |
| --- | --- |
| `format`, `approvalSha256` | `MPXROLLBACK1` and the fresh target approval digest |
| `knownGood` | Previously verified `revision` (full bundle commit), `pinCommit`, `image` (full digest reference), `version` and `manifest` (Helm SHA-256) |
| `storage` | Independently reobserved storage profile matching the target approval, including node, roots and binding identities |
| `suspended` | Current Kustomization API version, kind, metadata name, namespace, deletion timestamp if present and four MPX annotations, complete suspended spec, status conditions and `lastAttemptedRevision` (`sha1:<commit>`) |
| `drained`, `compatible` | Both true only after independent drain and target compatibility checks |
| `backupSha256` | Independently retained current backup manifest digest, for the suspended release version |

The controller must be idle and unchanged except for the different release
path and annotations. An unsuccessful release need never have been Ready.
Before approving the decision, compare the suspended path digest with the
retained signed Helm render for that release. Check the image, version,
source and pin annotations and attempted bundle revision against its
reviewed release records. The decision digest covers this observation.
The planner reproduces the suspended render from the checksum-pinned
template, the observed image digest and both version annotations. Its
SHA-256 must match the suspended path exactly. Stop if either release
requires a different template contract.

```bash
rollback=(--rollback "$DECISION" --rollback-sha256 "$DECISION_SHA256"
          --backup "$BACKUP" --restored "$REHEARSAL")
python3 -IBS tools/flux_plan.py "${inputs[@]}" "${check[@]}" "${rollback[@]}"
```

This check reads the retained backup and compares the pristine restore.
It cannot suspend, apply, resume or restore live data. On success follow
the separately authorized handoff and readiness procedure above. Retain
the original decision and repeat the same command with `--rollout "$ROLLOUT"`
and fresh source and rollout observations. Failure at any gate requires
stopping and preserving evidence. Never use a second writer to force a
rollback.
