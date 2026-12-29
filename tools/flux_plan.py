"""Check private, reviewed offline inputs and optionally write a suspended Flux plan."""
import argparse
import importlib.util
import json
from pathlib import Path
import re
import stat
import sys
import tarfile

ROOT = Path(__file__).resolve().parents[1]
TEMPLATE = ROOT / "deploy/flux/library.yaml.in"
TEMPLATE_SHA = "963d67affc5d62cbba8b37a5316c857e6d05bc76c480f05decf5f57e91ba420b"


def local_module(name, path):
    # Import only the reviewed implementation, never Python from a stage or source.
    spec = importlib.util.spec_from_file_location(name, ROOT / path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


image = local_module("mpx_image", "packaging/verify.py")
deploy = local_module("mpx_deploy", "deploy/reconcile.py")
recovery = local_module("mpx_recovery", "tools/recovery.py")
require = deploy.require
read = image.read_archive
sha = image.sha


def record(raw):
    def unique(pairs):
        require(len(pairs) == len(dict(pairs)), "Duplicate field")
        return dict(pairs)

    result = json.loads(raw.decode("utf-8"), object_pairs_hook=unique)
    require(isinstance(result, dict), "Expected a record")
    return result


def exact(obj, keys):
    require(isinstance(obj, dict) and set(obj) == set(keys.split()), "Unexpected fields")


def revision(value):
    require(isinstance(value, str) and re.fullmatch("[0-9a-f]{40}", value), "Expected a commit ID")
    return value


def workload(pin, version=None):
    template = read(TEMPLATE, 16384)
    require(sha(template) == TEMPLATE_SHA, "Review static workload changes")
    if version is not None:
        # Reproduce older pins only across the same reviewed workload contract.
        # The target version comes from the verified stage. For the suspended
        # release the independently approved decision authenticates the inputs.
        require(recovery.VERSION.fullmatch(version), "Invalid staged version")
        template, count = re.subn(rb'mpx\.local/version: "[0-9.]+"',
                                  f'mpx.local/version: "{version}"'.encode("ascii"), template)
        require(count == 2, "Unexpected version annotations")
    if deploy.summary_enabled(pin):
        # The only selected difference is the literal final env entry.
        anchor = b"            - name: HOME\n              value: /tmp\n"
        require(template.count(anchor) == 1, "Unexpected environment layout")
        template = template.replace(anchor, anchor +
                                    b"            - name: MPX_OBSERVABILITY\n              value: summary\n")
    raw = template.replace(b"@IMAGE@", pin["image"].encode("ascii"))
    require(sha(raw) == pin["manifest"], "Static workload differs from signed render")
    return raw


def verify_stage(stage, pin, source_hash):
    require(stat.S_ISDIR(stage.lstat().st_mode), "Expected a real stage directory")
    marker = "\n".join([pin["source"], source_hash, pin["archive"], pin["image"]]) + "\n"
    require(read(stage / "smoke.ok", 512) == marker.encode("ascii"), "Smoke record mismatch")
    source = image.source_files(stage / "source.tar", pin["source"], source_hash)
    archive = read(stage / "image.tar", 40 << 20)
    require(sha(archive) == pin["archive"], "Archive mismatch")
    digest, layer = image.image_layer(archive, pin["source"], {k: sha(v) for k, v in source.items()})
    require("localhost/mpx@" + digest == pin["image"], "Staged image mismatch")
    image.verify_layer(layer)
    return image.release(source)


def preflight(evidence, pin):
    # Reduced, independently reviewed projections. Require an existing deny-all
    # policy because a single Flux reconciliation cannot guarantee apply order.
    exact(evidence, "namespace services roleBindings networkPolicies storage claims volumes "
          "policyEnforced admittedManifest writers owners node mpxDev k8s repoDigests")
    ns = evidence["namespace"]
    require(ns["metadata"]["name"] == "mpx" and ns["status"]["phase"] == "Active"
            and ns["metadata"]["labels"]["pod-security.kubernetes.io/enforce"] == "restricted"
            and evidence["services"] == [] and evidence["roleBindings"] == []
            and evidence["writers"] == [], "Namespace or writer conflict")
    # Both resources must already belong to the same reviewed writer. No
    # create-on-missing, partial adoption, shared managers or force takeover.
    owners = evidence["owners"]
    exact(owners, "NetworkPolicy Deployment")
    require(owners["NetworkPolicy"] == owners["Deployment"]
            and owners["Deployment"] in ([deploy.MANAGER], ["kustomize-controller"]),
            "Unexpected field ownership")
    expected = dict(apiVersion="networking.k8s.io/v1", kind="NetworkPolicy",
                    metadata=dict(namespace="mpx", name=deploy.NAME, labels=deploy.LABELS),
                    spec=dict(podSelector=dict(matchLabels=deploy.LABELS),
                              policyTypes=["Ingress", "Egress"], ingress=[], egress=[]))
    require(evidence["networkPolicies"] == [expected] and evidence["policyEnforced"] is True
            and evidence["admittedManifest"] == pin["manifest"], "Policy or admission mismatch")
    local = evidence["storage"]
    exact(local, "node hostname class mpx-media mpx-catalog")
    exact(evidence["claims"], "mpx-media mpx-catalog")
    exact(evidence["volumes"], "mpx-media mpx-catalog")
    identities, roots = set(), []
    for name, mode in (("mpx-media", "ReadOnlyMany"), ("mpx-catalog", "ReadWriteOnce")):
        entry = local[name]
        require(isinstance(entry, list) and len(entry) == 3
                and all(isinstance(s, str) and s for s in entry), "Invalid binding profile")
        root = Path(entry[0])
        require(root.is_absolute() and root.anchor == "/" and ".." not in root.parts
                and all(not root.is_relative_to(p) and not p.is_relative_to(root) for p in roots),
                "Overlapping storage")
        roots.append(root)
        identities.update(entry[1:])
        claim, pv = evidence["claims"][name], evidence["volumes"][name]
        require(claim["metadata"]["name"] == pv["metadata"]["name"] == name
                and claim["metadata"]["namespace"] == "mpx"
                and all(o["spec"].get("volumeMode", "Filesystem") == "Filesystem"
                        and not o["metadata"].get("deletionTimestamp") for o in (pv, claim)),
                "Wrong storage target")
        deploy.binding(name, mode, claim, pv, local)
    require(len(identities) == 4 and all(isinstance(local[k], str) and local[k]
            for k in ("class", "node", "hostname")), "Invalid storage identities")
    require(evidence["node"] == local["node"]
            and evidence["mpxDev"] == evidence["k8s"] == pin["image"]
            and isinstance(evidence["repoDigests"], list)
            and pin["image"] in evidence["repoDigests"], "Image missing on bound node")


def encode(obj):
    return (json.dumps(obj, indent=2, sort_keys=True) + "\n").encode()


def reviewed_plan(approval_file, approved_sha256, pin_file, stage):
    raw = read(approval_file, 256 << 10)
    require(sha(raw) == approved_sha256, "Unapproved review record")
    approved = record(raw)
    exact(approved, "pinCommit pinSha256 sourceSha256 namespace sourceName serviceAccountName evidence")
    pin_raw = read(pin_file, 4096)
    require(sha(pin_raw) == approved["pinSha256"], "Unapproved pin")
    pin = deploy.read_pin(pin_raw)
    require(revision(approved["pinCommit"]) != pin["source"], "Expected separate pin commit")
    for key in ("sourceName", "namespace", "serviceAccountName"):
        require(re.fullmatch("[a-z]([a-z0-9-]{0,61}[a-z0-9])?", approved[key]),
                "Invalid controller or source name")
    require(approved["serviceAccountName"] != "default", "Dedicated reconciler required")
    version = verify_stage(stage, pin, approved["sourceSha256"])
    raw = workload(pin, version)
    preflight(approved["evidence"], pin)
    versions = re.findall(rb' +mpx\.local/version: "([0-9.]+)"', raw)
    require(versions == [version.encode("ascii")] * 2, "Workload version mismatch")

    # Keep controller configuration outside the static, content-addressed path.
    path = Path("mpx") / pin["manifest"]
    controller = {
        "apiVersion": "kustomize.toolkit.fluxcd.io/v1", "kind": "Kustomization",
        "metadata": {"name": deploy.NAME, "namespace": approved["namespace"],
                     "annotations": {"mpx.local/version": versions[0].decode("ascii"),
                                     "mpx.local/pin-commit": approved["pinCommit"],
                                     "mpx.local/source-commit": pin["source"],
                                     "mpx.local/image": pin["image"]}},
        "spec": {
            "sourceRef": {"kind": "GitRepository", "name": approved["sourceName"]},
            "serviceAccountName": approved["serviceAccountName"],
            "targetNamespace": "mpx", "path": "./" + path.as_posix(),
            "suspend": True, "prune": False, "force": False, "deletionPolicy": "Orphan",
            "interval": "2m", "retryInterval": "1m", "timeout": "3m",
            "healthChecks": [{"apiVersion": "apps/v1", "kind": "Deployment",
                              "name": deploy.NAME, "namespace": "mpx"}],
        },
    }
    if deploy.summary_enabled(pin):
        controller["metadata"]["annotations"]["mpx.local/observability"] = "summary"
    index = {"apiVersion": "kustomize.config.k8s.io/v1beta1", "kind": "Kustomization",
             "resources": ["library.yaml"]}
    files = {Path("controller.json"): encode(controller), path / "library.yaml": raw,
             path / "kustomization.yaml": encode(index)}
    return files, approved


def plan(approval_file, approved_sha256, pin_file, stage):
    files, approved = reviewed_plan(approval_file, approved_sha256, pin_file, stage)
    return files, approved["evidence"]["storage"]["node"]


def write_plan(root, files):
    root.mkdir(mode=0o700)  # Never overwrite a previous release or write to an existing tree.
    for path, data in files.items():
        target = root / path
        target.parent.mkdir(parents=True, exist_ok=True)
        with target.open("xb") as stream:
            stream.write(data)


def current(obj):
    generation = obj["metadata"]["generation"]
    status = obj["status"]
    ready = [c for c in status["conditions"] if c["type"] == "Ready"]
    return (type(generation) is int and generation > 0
            and type(status["observedGeneration"]) is int and status["observedGeneration"] == generation
            and len(ready) == 1 and ready[0]["status"] == "True"
            and type(ready[0]["observedGeneration"]) is int and ready[0]["observedGeneration"] == generation
            and not any(c["type"] in ("Reconciling", "Stalled") and c["status"] == "True"
                        for c in status["conditions"]))


def bundle_controller(files, commit):
    controller = record(files[Path("controller.json")])
    annotations = controller["metadata"]["annotations"]
    require(revision(commit) not in (annotations["mpx.local/source-commit"], annotations["mpx.local/pin-commit"]),
            "Bundle revision must differ from both MPX commits")
    return controller


def check_source(root, files, source_file, commit):
    # Compare a reviewed local copy of the selected artifact, not a moving branch.
    controller = bundle_controller(files, commit)
    source = record(read(source_file, 16384))
    meta, spec, status = source["metadata"], source["spec"], source["status"]
    exact(spec, "ref suspend")
    require(source["apiVersion"] == "source.toolkit.fluxcd.io/v1"
            and source["kind"] == "GitRepository"
            and meta["namespace"] == controller["metadata"]["namespace"]
            and meta["name"] == controller["spec"]["sourceRef"]["name"]
            and not meta.get("deletionTimestamp") and spec["suspend"] is False
            and spec["ref"] == {"commit": commit}, "Wrong or mutable source")
    require(current(source) and status["artifact"]["revision"] == "sha1:" + commit,
            "Source not current and ready")
    directory = Path(controller["spec"]["path"])
    # The signed plan supplies the private controller. The public artifact
    # must contain just the selected workload and index, even on rollback.
    require(directory.parent == Path("mpx") and re.fullmatch("[0-9a-f]{64}", directory.name),
            "Unexpected source path")
    names = {"library.yaml", "kustomization.yaml"}
    for part, children in ((root, {"mpx"}), (root / "mpx", {directory.name}),
                           (root / directory, names)):
        require(stat.S_ISDIR(part.lstat().st_mode), "Invalid source directory")
        require({p.name for p in part.iterdir()} == children, "Unexpected bundle contents")
    for name in names:
        path = directory / name
        data = files[path]
        require(read(root / path, len(data)) == data, "Source differs from reviewed plan")


def check_rollout(snapshot, files, commit, approved_node):
    # Offline secondary check of operator evidence. A source Ready condition
    # alone says nothing about the workload, local image store or resident.
    exact(snapshot, "controller deployment replicaSets pods healthExit proxy")
    planned = bundle_controller(files, commit)
    live = snapshot["controller"]
    status = live["status"]
    planned["spec"]["suspend"] = False
    # Reject extra patches, cross-namespace refs, substitutions and other
    # unreviewed transformations even if the controller reports Ready.
    require(deploy.matches(planned, live) and live["spec"] == planned["spec"]
            and not live["metadata"].get("deletionTimestamp") and current(live)
            and status["lastAppliedRevision"] == status["lastAttemptedRevision"] == "sha1:" + commit,
            "Controller has not reconciled the reviewed revision")
    workload = snapshot["deployment"]
    meta, status = workload["metadata"], workload["status"]
    require(meta["name"] == deploy.NAME and meta["namespace"] == "mpx"
            and not meta.get("deletionTimestamp") and type(meta["generation"]) is int
            and meta["generation"] > 0 and type(status["observedGeneration"]) is int
            and meta["generation"] == status["observedGeneration"]
            and all(type(status[key]) is int and status[key] == 1
                    for key in ("replicas", "updatedReplicas", "availableReplicas", "readyReplicas")),
            "Incomplete rollout")

    def owned(child, parent):
        refs = child["metadata"]["ownerReferences"]
        uid = parent["metadata"]["uid"]
        return (isinstance(uid, str) and uid and len(refs) == 1
                and refs[0]["controller"] is True and refs[0]["uid"] == uid)

    pod, = snapshot["pods"]
    require(any(rs["metadata"].get("deletionTimestamp") is None and owned(pod, rs) and owned(rs, workload)
                for rs in snapshot["replicaSets"]), "Unexpected or terminating pod owner")
    require(pod.get("spec", {}).get("nodeName") == approved_node, "Pod placement differs from approved storage")
    ready = [c["status"] for c in pod["status"].get("conditions", []) if c["type"] == "Ready"]
    require(ready == ["True"], "Expected one Ready pod condition")
    annotations = planned["metadata"]["annotations"]
    mode = annotations.get("mpx.local/observability")
    require(live["metadata"]["annotations"].get("mpx.local/observability") == mode,
            "Controller observability mismatch")
    for spec in (workload["spec"]["template"]["spec"], pod["spec"]):
        app, = spec["containers"]
        require(app["name"] == "mpx" and "envFrom" not in app
                and app["env"] == deploy.library_env(mode == "summary"), "Unapproved runtime environment")
    version = annotations["mpx.local/version"]
    require(all(obj["metadata"].get("annotations", {}).get("mpx.local/version") == version
                for obj in (workload, pod)), "Running version mismatch")
    ref = planned["metadata"]["annotations"]["mpx.local/image"]
    container, = pod["status"]["containerStatuses"]
    require(pod["metadata"]["namespace"] == "mpx" and not pod["metadata"].get("deletionTimestamp")
            and pod["status"]["phase"] == "Running" and container["name"] == "mpx"
            and container["ready"] is True and container["imageID"].split("@")[-1] == ref.split("@")[1],
            "Running image or readiness mismatch")
    require(type(snapshot["healthExit"]) is int and snapshot["healthExit"] == 0
            and snapshot["proxy"]["ok"] is True
            and snapshot["proxy"] == {"ok": True, "result": {"items": [], "next": None}},
            "Resident health or proxy failed")


def check_rollback(args, files, approved):
    """Bind the existing target checks to a separately reviewed rollback decision."""
    raw = read(args.rollback, 128 << 10)
    require(sha(raw) == args.rollback_sha256, "Unapproved rollback record")
    decision = record(raw)
    exact(decision, "format approvalSha256 knownGood storage suspended drained compatible backupSha256")
    evidence = approved["evidence"]
    require(decision["format"] == "MPXROLLBACK1" and decision["approvalSha256"] == args.approved_sha256
            and decision["compatible"] is True and decision["drained"] is True
            and decision["storage"] == evidence["storage"]
            and evidence["owners"] == dict.fromkeys(deploy.KINDS, ["kustomize-controller"]),
            "Rollback needs compatible state, unchanged bindings and exclusive Flux ownership")

    target = bundle_controller(files, args.revision)
    meta = target["metadata"]
    desired = meta["annotations"]
    require(decision["knownGood"] == dict(revision=args.revision, pinCommit=approved["pinCommit"],
            image=desired["mpx.local/image"], version=desired["mpx.local/version"],
            manifest=target["spec"]["path"].split("/")[-1]), "Target differs from known good release")

    # A failed rollout may never have become Ready. Require the actual suspended
    # controller, its last attempted revision and a separately attested drain.
    old = decision["suspended"]
    prior = old["metadata"]
    status = old["status"]
    path = old["spec"]["path"]
    require(old["apiVersion"] == target["apiVersion"] and old["kind"] == target["kind"]
            and prior["name"] == meta["name"] and prior["namespace"] == meta["namespace"]
            and prior.get("deletionTimestamp") is None
            and re.fullmatch(r"\./mpx/[0-9a-f]{64}", path) and path != target["spec"]["path"]
            and deploy.matches(dict(target["spec"], path=path), old["spec"])
            and old["spec"] == dict(target["spec"], path=path)
            and isinstance(status["conditions"], list)
            and all(isinstance(c, dict) and isinstance(c.get("type"), str) and c["type"]
                    and c.get("status") in ("True", "False", "Unknown")
                    and (c["type"] != "Reconciling" or c["status"] == "False")
                    for c in status["conditions"]),
            "Rollback requires the same suspended, idle controller")
    current = prior["annotations"]
    prior_revision = status["lastAttemptedRevision"]
    require(re.fullmatch("sha1:[0-9a-f]{40}", prior_revision)
            and prior_revision != "sha1:" + args.revision
            and len({prior_revision[5:], revision(current["mpx.local/pin-commit"]),
                     revision(current["mpx.local/source-commit"])}) == 3
            and current["mpx.local/pin-commit"] != approved["pinCommit"]
            and re.fullmatch("localhost/mpx@sha256:[0-9a-f]{64}", current["mpx.local/image"])
            and current["mpx.local/image"] != desired["mpx.local/image"], "Expected a different installed release")
    # The approved decision covers the suspended path and annotations.
    # Reproduce that release's reviewed render, independently of the target,
    # and require its exact digest at the controller's content-addressed path.
    previous = {"image": current["mpx.local/image"], "manifest": path.removeprefix("./mpx/")}
    if "mpx.local/observability" in current:
        previous["observability"] = current["mpx.local/observability"]
    workload(previous, current["mpx.local/version"])
    recovery.check(args.backup, decision["backupSha256"], current["mpx.local/version"], args.restored)


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    parser.add_argument("--approval", required=True, type=Path)
    parser.add_argument("--approved-sha256", required=True)
    parser.add_argument("--pin", type=Path, default=ROOT / deploy.PIN)
    parser.add_argument("--stage", required=True, type=Path)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--write", type=Path, help="create a new private review directory")
    mode.add_argument("--check", type=Path, help="compare a local copy of the reviewed source")
    parser.add_argument("--source-status", type=Path)
    parser.add_argument("--rollout", type=Path, help="also check a post-resume snapshot with --check")
    parser.add_argument("--revision", help="approved bundle repository commit")
    parser.add_argument("--rollback", type=Path, help="independent rollback decision for --check")
    parser.add_argument("--rollback-sha256", help="independently approved rollback decision digest")
    parser.add_argument("--backup", type=Path, help="retained recovery directory")
    parser.add_argument("--restored", type=Path, help="isolated restore rehearsal")
    args = parser.parse_args(argv)
    if (args.check is not None) != (args.source_status is not None) or (
            args.check is not None) != (args.revision is not None):
        parser.error("--check, --source-status and --revision must be supplied together")
    if args.rollout and not args.check:
        parser.error("--rollout requires --check")
    rollback = [v is not None for v in (args.rollback, args.rollback_sha256, args.backup, args.restored)]
    if any(rollback) and not (all(rollback) and args.check):
        parser.error("Use --rollback, --rollback-sha256, --backup and --restored together with --check")
    files, approved = reviewed_plan(args.approval, args.approved_sha256, args.pin, args.stage)
    approved_node = approved["evidence"]["storage"]["node"]
    if args.write:
        write_plan(args.write, files)
    if args.check:
        check_source(args.check, files, args.source_status, args.revision)
    if args.rollback:
        check_rollback(args, files, approved)
        print("Offline rollback evidence matches the approved target and isolated restore.")
    if args.rollout:
        check_rollout(record(read(args.rollout, 128 << 10)), files, args.revision, approved_node)
        print("Offline rollout evidence matches. No live checks performed.")
    else:
        print("Offline plan verified. Controller manifest suspended. Live readiness unverified.")


if __name__ == "__main__":
    try:
        main()
    except (OSError, ValueError, KeyError, TypeError, IndexError, AttributeError, OverflowError, RecursionError,
            tarfile.TarError, tarfile.HeaderError):
        sys.exit("Flux plan rejected. Check approval, stage, bindings, source and output.")
