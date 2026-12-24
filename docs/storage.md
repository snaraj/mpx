# Optional storage claims for MPX

Use [mpx-storage](../deploy/mpx-storage) as a separate Helm release only
when the library needs new claims. If both claims already exist, skip this
chart and use the application chart with `storage=library`. A disposable
trial needs neither claim. The application never selects a StorageClass or
manages storage resources.

The companion renders exactly two namespaced, filesystem-mode
PersistentVolumeClaims (PVCs). Their names are independent of the release
name. Use the same namespace as the application and only one claim pair
per namespace.

| Values key | PVC | Mount in the library pod | Contents |
| --- | --- | --- | --- |
| `media` | `mpx-media` | `/var/lib/mpx/media` read-only | Collection root, including artwork |
| `catalog` | `mpx-catalog` | `/var/lib/mpx` read-write | Catalog, playback state and SQLite sidecars |

Both claims request `ReadWriteOnce` for compatibility with single-node
filesystem volumes. The application enforces read-only access to the media
mount. Keep a single catalog writer. Prepare the catalog for SQLite locking,
writable by UID/GID 65532, with an empty `media/` mount point. Prepare media
for reading and directory traversal. Confirm that both volumes and the
verified image are usable on the same eligible node.

## Choose binding separately for each claim

Defaults intentionally fail validation. Each claim needs an explicit,
nonempty `storageClassName` and a positive whole `size` ending in `Mi`, `Gi`
or `Ti`. The byte count must fit a signed 64-bit integer. Names use lowercase
DNS labels separated by dots. Neither a default class nor classless storage
is selected implicitly.

**Static binding is the default.** Set `volumeName` to an existing persistent
volume (PV) name. Each PV must be distinct, compatible with the requested
class, capacity, access mode and filesystem mode, and available or reserved
for the exact claim and namespace. Verify the media PV contains the intended
collection. The chart does not create or modify PVs or StorageClasses.

For example, save these illustrative values as `claims.yaml` in a private
working directory. Replace the example names and sizes with reviewed values.

```yaml
media:
  storageClassName: archive.test
  size: 2Ti
  volumeName: existing-media
catalog:
  storageClassName: state.test
  size: 32Gi
  volumeName: existing-catalog
```

**Dynamic provisioning requires explicit opt-in per claim.** Set the boolean
`allowDynamicProvisioning: true` and omit `volumeName` or set it to `""`.
Combining a named PV and dynamic opt-in fails validation. Leaving both
choices unset also fails. For example, to keep media static and request a
new catalog, replace only the `catalog` block above with this block.

```yaml
catalog:
  storageClassName: local-dynamic.test
  size: 32Gi
  allowDynamicProvisioning: true
```

The two classes may be identical or different. Both claims may opt in
independently. Omitting `spec.volumeName` lets Kubernetes select a matching PV
or provision a volume through the selected class. A new media volume starts
without your collection and requires separate population. With delayed
binding (`WaitForFirstConsumer`), a claim may remain Pending until a consumer
is scheduled.

**Applying a dynamic PVC can trigger provisioning and charges.** Only use
an existing, approved zero-cost storage arrangement. The chart contains
no provider calls, provisioner installation, hooks, host paths, workload,
credentials or storage-class changes. Rendering and local tests create no
cluster resources.

## Render and verify locally

Run from the directory containing `deploy/`. Substitute the path to your
private values file. These commands only lint and render.

```sh
helm lint --strict deploy/mpx-storage -f claims.yaml
helm template storage-test deploy/mpx-storage --namespace private-test -f claims.yaml
bash deploy/verify-storage.sh
```

The verifier uses Bash, Helm, Mike Farah's yq v4 and jq. It checks both static,
both dynamic and each mixed pair against exact expected objects. It rejects
invalid names, conflicting bindings, omitted classes, invalid quantities,
unexpected fields and attempts to override the fixed names. It also exercises
the template guards with Helm schema validation disabled when supported.

For strict Kubernetes validation, supply a trusted local standalone-strict
PVC schema for the target version as an absolute JSON file path. The verifier
accepts the path as its sole argument or in `KUBECONFORM_SCHEMA_FILE`.
Set `MPX_REQUIRE_SCHEMA=1` to fail if no file was supplied.

```sh
MPX_REQUIRE_SCHEMA=1 bash deploy/verify-storage.sh "$KUBECONFORM_SCHEMA_FILE"
```

Only internal schema references are accepted. Without a configured file the
optional kubeconform check reports a skip. Offline checks cannot verify real
volume contents, binding, actual permissions, reclaim policy, cost or runtime
mounts. Confirm the chosen bindings and media identity before scanning.

## Retention and changes

Both PVCs carry `helm.sh/resource-policy: keep`. This asks Helm to leave each
claim in place when an operation would otherwise remove it. Kept claims can
outlive the release and block a later installation under the same fixed
names. Check existing objects before reinstalling. Never force adoption or
delete a claim to clear a name conflict.

**Helm keep does not set the PV reclaim policy to Retain.** Namespace deletion
or an explicit PVC deletion can still release a volume. A PV with a `Delete`
reclaim policy may lose its backing data. Verify the actual PV policy and
independent backups before relying on retention. If retention is required,
arrange it independently with the storage administrator.

Treat a class or binding change as a separately planned data migration.
Editing chart values does not move media or change an existing volume's
class. Keep backups of both the collection and the catalog.
