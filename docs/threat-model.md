# MPX development workload decision

## Purpose and boundary

Run a single isolated music-server process on a trusted development node. This decision covers disposable synthetic data in an application-specific namespace. It does not activate a production GitOps source or direct traffic to the application. Deployment requires an independent review of this decision, the release chart and its exact image inputs.

The only client is an operator with existing authorized command execution on the node. A trusted player launches a process over the existing authenticated channel. The application does not listen on an interface. Every party able to execute a command in the pod can access all its recordings and control playback. Do not reuse this design for guest access, separate tenants or internet streaming.

## Failure and abuse cases

| Risk | Prevention and check |
|---|---|
| Media content or filenames influence the operator shell | Pass paths as data, bind reads to open descriptors and hashes, reject unsafe transfer inputs, use text rendering for tags. Exercise damaged files, stale versions and source replacement. |
| Deployment acquires network or host authority | A dedicated restricted namespace, explicit deny-all policy before scheduling, no Service, no host privileges, no API credential, no granted RBAC. Reject chart overrides for these fields. Check the admitted pod, including injected containers and projected volumes. |
| An untrusted change gets execution privileges | Tests run on explicitly reviewed local source. No push-triggered private runner, credential injection, package installation or execution of arbitrary remote branch code. Source and image identifiers are independently checked before promotion. |
| Registry or package substitution | Build an offline, local-only image from the reviewed application and installed distribution runtime. Require the manifest digest and never pull at runtime. This trusts the node OS package supply chain. Record runtime versions, image provenance and digest. |
| Playback competes with indexing | Keep transport state separate, set pod resource limits and use a bounded staging area. An excessively large import still risks eviction. Keep the source and any durable backup outside the pod. |
| Broken release or data loss | Never put the sole copy of music in ephemeral storage. Preserve the previous digest and reviewed manifests. Reapply them to roll back, restage test data and recheck actual playback. |
| Private media or identities travel with a build | Use explicit source and runtime package allowlists. No local media, profile, index, secrets, machine inventories or private operator scripts enter Git or OCI. |

## Non-goals and unresolved risks

The chart cannot prove that the cluster enforces policy. A denied admission is a stop condition, never a reason to relax controls. The stdio process does not authenticate individual users or provide per-user authorization. Local browser storage has no separate application encryption. Scanning malformed audio safely, dependency patching, resource exhaustion and power-loss behavior need continued review. Public distribution needs a separate licensing, dependency and provenance decision. Durable storage, additional workload identities, network paths or a production reconciliation source each require a new review.
