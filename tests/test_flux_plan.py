"""Exercise the entire offline planner using synthetic staged OCI and binding data."""
from contextlib import redirect_stdout
from copy import deepcopy
from io import BytesIO, StringIO
import json
import os
from pathlib import Path
import sys
import tarfile
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[1]
if __name__ == "__main__":
    sys.path.insert(0, str(ROOT))

from tests.test_image import builder, elf
from tools import flux_plan as flux
from tests.test_recovery import fixture, scratch


def evidence(pin):
    local = dict(node="test-node", hostname="test-label", **{"class": "local"})
    claims, volumes = {}, {}
    for name, access in (("mpx-media", "ReadOnlyMany"), ("mpx-catalog", "ReadWriteOnce")):
        path, uid, claim = local[name] = ["/" + name, name + "-pv", name + "-claim"]
        claims[name] = dict(metadata=dict(name=name, namespace="mpx", uid=claim),
                            status=dict(phase="Bound"), spec=dict(volumeName=name,
                            accessModes=[access], storageClassName="local"))
        host = dict(key="kubernetes.io/hostname", operator="In", values=[local["hostname"]])
        affinity = dict(required=dict(nodeSelectorTerms=[dict(matchExpressions=[host])]))
        volumes[name] = dict(metadata=dict(name=name, uid=uid), status=dict(phase="Bound"),
                             spec=dict(storageClassName="local", persistentVolumeReclaimPolicy="Retain",
                                       accessModes=[access], local=dict(path=path), nodeAffinity=affinity,
                                       claimRef=dict(name=name, namespace="mpx", uid=claim)))
    labels = {"pod-security.kubernetes.io/enforce": "restricted"}
    namespace = dict(metadata=dict(name="mpx", labels=labels), status=dict(phase="Active"))
    policy = dict(apiVersion="networking.k8s.io/v1", kind="NetworkPolicy",
                  metadata=dict(namespace="mpx", name="library-mpx", labels=flux.deploy.LABELS),
                  spec=dict(podSelector=dict(matchLabels=flux.deploy.LABELS),
                            policyTypes=["Ingress", "Egress"], ingress=[], egress=[]))
    return dict(namespace=namespace, services=[], roleBindings=[], networkPolicies=[policy],
                owners=dict(NetworkPolicy=["mpx-development"], Deployment=["mpx-development"]),
                policyEnforced=True, writers=[], admittedManifest=pin["manifest"],
                storage=local, claims=claims, volumes=volumes, node=local["node"],
                mpxDev=pin["image"], k8s=pin["image"], repoDigests=[pin["image"]])


class PlanTests(unittest.TestCase):
    def setUp(self):
        tmp = scratch()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.output = self.root / "result"
        self.stage = self.root / "stage"
        self.stage.mkdir()
        self.pin_file = self.root / "pin"
        self.approval_file = self.root / "approval"
        self.make_release("a" * 40, "b" * 40)

    def make_release(self, commit, pin_commit, version=None):
        source = self.stage / "source.tar"
        image = self.stage / "image.tar"
        declaration = ((ROOT / "src/version.rs").read_bytes() if version is None else
                       f'pub const VERSION: &str = "{version}";\n'.encode())
        files = {"src/version.rs": declaration, "src/main.rs": b"fn main() {}", "web/index.html": b"<html></html>"}
        with tarfile.open(source, "w", format=tarfile.PAX_FORMAT, pax_headers={"comment": commit}) as tar:
            for name, data in files.items():
                item = tarfile.TarInfo(name)
                item.size = len(data)
                tar.addfile(item, BytesIO(data))
        output = StringIO()
        with (patch.object(builder, "sources", return_value=files),
              patch.object(builder, "compile_binary", return_value=elf()),
              patch.object(builder.platform, "system", return_value="Linux"),
              patch.object(builder.platform, "machine", return_value="aarch64"),
              patch.object(os, "getuid", return_value=1000),
              patch.object(os, "geteuid", return_value=1000), redirect_stdout(output)):
            builder.build(image, commit)
        ref = output.getvalue().strip()
        raw = flux.TEMPLATE.read_bytes().replace(b"@IMAGE@", ref.encode())
        if version:
            current = flux.image.release({"src/version.rs": (ROOT / "src/version.rs").read_bytes()})
            raw = raw.replace(f'mpx.local/version: "{current}"'.encode(), f'mpx.local/version: "{version}"'.encode())
        manifest = flux.sha(raw)
        self.pin = dict(source=commit, image=ref, manifest=manifest, archive=flux.sha(image.read_bytes()))
        self.approval = dict(pinCommit=pin_commit, sourceSha256=flux.sha(source.read_bytes()),
                             namespace="control", sourceName="offline", serviceAccountName="mpx-writer",
                             evidence=evidence(self.pin))
        self.seal()

    def seal(self):
        self.pin_file.write_bytes(flux.encode(self.pin))
        self.approval["pinSha256"] = flux.sha(self.pin_file.read_bytes())
        fields = (self.pin["source"], self.approval["sourceSha256"], self.pin["archive"], self.pin["image"])
        (self.stage / "smoke.ok").write_bytes(("\n".join(fields) + "\n").encode())
        self.approval_file.write_bytes(flux.encode(self.approval))
        self.digest = flux.sha(self.approval_file.read_bytes())

    def plan(self):
        files, node = flux.plan(self.approval_file, self.digest, self.pin_file, self.stage)
        self.assertEqual(node, self.approval["evidence"]["storage"]["node"])
        return files

    def test_rendered_workload_contract(self):
        # Source commits precede the signed pin update. The chart gate compares
        # the exact template with a fresh Helm render independently of that pin.
        pin = self.pin
        raw = flux.workload(pin)
        self.assertEqual(flux.sha(raw), pin["manifest"])
        self.assertEqual(raw.count(b"\nkind: "), 2)
        for field in (b"imagePullPolicy: Never", b"replicas: 1", b"type: Recreate",
                      b'command: ["/app/mpx", "health"]', b"automountServiceAccountToken: false",
                      b"claimName: mpx-catalog", b"claimName: mpx-media"):
            self.assertIn(field, raw)
        self.assertEqual(raw.count(b"readOnly: true"), 2)

    def test_only_approved_summary_changes_the_environment(self):
        old = flux.workload(self.pin)
        self.pin["observability"] = "summary"
        with self.assertRaisesRegex(ValueError, "signed render"):
            flux.workload(self.pin)
        anchor = b"            - name: HOME\n              value: /tmp\n"
        addition = b"            - name: MPX_OBSERVABILITY\n              value: summary\n"
        raw = old.replace(anchor, anchor + addition)
        self.pin["manifest"] = flux.sha(raw)
        self.approval["evidence"]["admittedManifest"] = self.pin["manifest"]
        self.seal()
        files = self.plan()
        self.assertEqual(files[Path("mpx") / self.pin["manifest"] / "library.yaml"], raw)
        commit = "e" * 40
        live = self.rollout(files, commit)
        node = self.approval["evidence"]["storage"]["node"]
        flux.check_rollout(live, files, commit, node)
        for spec in (live["pods"][0]["spec"], live["deployment"]["spec"]["template"]["spec"]):
            c, = spec["containers"]
            for edit in (dict(env=flux.deploy.library_env(False)), dict(envFrom=[{}])):
                with patch.dict(c, edit), self.assertRaisesRegex(ValueError, "Unapproved runtime"):
                    flux.check_rollout(live, files, commit, node)
        with patch.dict(self.pin, observability="other"), self.assertRaisesRegex(ValueError, "observability"):
            flux.workload(self.pin)

    def test_opt_in_isolated_suspended_plan(self):
        args = ["--approval", str(self.approval_file), "--approved-sha256", self.digest,
                "--pin", str(self.pin_file), "--stage", str(self.stage)]
        before = set(self.root.iterdir())
        with redirect_stdout(StringIO()):
            flux.main(args)
            self.assertEqual(set(self.root.iterdir()), before)
            flux.main(args + ["--write", str(self.output)])
            with self.assertRaises(FileExistsError):
                flux.main(args + ["--write", str(self.output)])
        controller = json.loads((self.output / "controller.json").read_bytes())
        spec = controller["spec"]
        self.assertIs(spec["suspend"], True)
        self.assertIs(spec["prune"], False)
        self.assertIs(spec["force"], False)
        self.assertEqual(spec["deletionPolicy"], "Orphan")
        self.assertEqual(spec["healthChecks"], [dict(apiVersion="apps/v1", kind="Deployment",
                                                    name="library-mpx", namespace="mpx")])
        self.assertEqual(spec["sourceRef"], {"kind": "GitRepository", "name": "offline"})
        self.assertEqual(spec["serviceAccountName"], "mpx-writer")
        bundle = self.output / spec["path"]
        self.assertEqual(bundle, self.output / "mpx" / self.pin["manifest"])
        self.assertEqual(json.loads((bundle / "kustomization.yaml").read_bytes())["resources"],
                         ["library.yaml"])
        self.assertEqual(flux.sha((bundle / "library.yaml").read_bytes()), self.pin["manifest"])
        self.assertNotIn(b"test-node", b"".join(self.plan().values()))

    def test_pin_approval_and_static_contract(self):
        self.approval_file.write_bytes(self.approval_file.read_bytes() + b" ")
        with self.assertRaisesRegex(ValueError, "review record"):
            self.plan()
        self.seal()
        self.pin_file.write_bytes(self.pin_file.read_bytes() + b" ")
        with self.assertRaisesRegex(ValueError, "Unapproved pin"):
            self.plan()
        with self.assertRaises(ValueError):
            flux.record(b'{"evidence":{"node":1,"node":2}}')
        for key, value in (("serviceAccountName", "default"), ("sourceName", "a/../b"),
                           ("namespace", "other\n"), ("pinCommit", "main"), ("url", "outside")):
            with self.subTest(key=key), patch.dict(self.approval, {key: value}):
                self.seal()
                with self.assertRaises(ValueError):
                    self.plan()
        self.pin["manifest"] = "0" * 64
        self.seal()
        with self.assertRaisesRegex(ValueError, "signed render"):
            self.plan()

    def test_reject_linked_stage_inputs_and_output(self):
        marker = self.stage / "smoke.ok"
        original = self.root / "saved"
        marker.rename(original)
        marker.symlink_to(original)
        with self.assertRaises((OSError, ValueError)):
            self.plan()
        marker.unlink()
        original.rename(marker)
        self.output.symlink_to(self.stage, target_is_directory=True)
        with self.assertRaises(FileExistsError):
            flux.write_plan(self.output, self.plan())
        self.assertFalse((self.stage / "controller.json").exists())

    def test_stage_must_match_even_if_marker_agrees(self):
        for name in ("smoke.ok", "source.tar", "image.tar"):
            path = self.stage / name
            original = path.read_bytes()
            with self.subTest(name=name):
                path.write_bytes(original + b"x")
                with self.assertRaises(ValueError):
                    self.plan()
                path.write_bytes(original)
        ref = self.pin["image"] = "localhost/mpx@sha256:" + "f" * 64
        self.pin["manifest"] = flux.sha(flux.TEMPLATE.read_bytes().replace(b"@IMAGE@", ref.encode()))
        self.approval["evidence"] = evidence(self.pin)
        self.seal()
        with self.assertRaisesRegex(ValueError, "Staged image mismatch"):
            self.plan()

    def test_policy_binding_handoff_and_residency(self):
        bad = [
            ("namespace.status.phase", "Terminating"), ("services", [{}]), ("roleBindings", [{}]),
            ("policyEnforced", 1), ("networkPolicies", []), ("networkPolicies.0.spec.egress", [{}]),
            ("owners.Deployment", ["other"]), ("owners.NetworkPolicy", ["kustomize-controller"]),
            ("owners.Deployment", ["mpx-development", "kustomize-controller"]),
            ("writers", ["mpx-development"]), ("admittedManifest", "0" * 64),
            ("claims.mpx-media.metadata.uid", "other"), ("claims.mpx-catalog.status.phase", "Pending"),
            ("volumes.mpx-media.spec.accessModes", ["ReadWriteOnce"]),
            ("volumes.mpx-catalog.spec.persistentVolumeReclaimPolicy", "Delete"),
            ("volumes.mpx-catalog.spec.nodeAffinity", {}), ("storage.mpx-media.0", "/mpx-catalog/sub"),
            ("node", "elsewhere"), ("k8s", "tag"), ("mpxDev", None), ("repoDigests", []),
        ]
        for path, value in bad:
            with self.subTest(path=path):
                changed = deepcopy(self.approval["evidence"])
                parts = [int(s) if s.isdigit() else s for s in path.split(".")]
                obj = changed
                for part in parts[:-1]:
                    obj = obj[part]
                obj[parts[-1]] = value
                with self.assertRaises(ValueError):
                    flux.preflight(changed, self.pin)

    def test_verify_materialized_source_and_detect_drift(self):
        files = self.plan()
        flux.write_plan(self.output, files)
        commit = "c" * 40
        source = dict(apiVersion="source.toolkit.fluxcd.io/v1", kind="GitRepository",
                      metadata=dict(name="offline", namespace="control", generation=2),
                      spec=dict(ref=dict(commit=commit), suspend=False), status=dict(observedGeneration=2,
                      artifact=dict(revision="sha1:" + commit),
                      conditions=[dict(type="Ready", status="True", observedGeneration=2)]))
        def check(revision=commit):
            status = self.root / "status"
            status.write_bytes(flux.encode(source))
            flux.check_source(self.output, files, status, revision)
        # The operator keeps the controller private. A copied plan, a
        # second release or an unrelated root file is never a source artifact.
        with self.assertRaisesRegex(ValueError, "Unexpected bundle contents"):
            check()
        (self.output / "controller.json").unlink()
        check()
        for path in (self.output / "extra", self.output / "mpx" / ("0" * 64)):
            path.mkdir()
            with self.assertRaisesRegex(ValueError, "Unexpected bundle contents"):
                check()
            path.rmdir()
        for revision in (self.pin["source"], self.approval["pinCommit"]):
            with (self.subTest(revision=revision), patch.dict(source["spec"]["ref"], commit=revision),
                  patch.dict(source["status"]["artifact"], revision="sha1:" + revision),
                  self.assertRaisesRegex(ValueError, "Bundle revision")):
                check(revision)
        for obj, key, value in ((source["spec"], "ref", {"branch": "main"}),
                                (source["metadata"], "name", "other"),
                                (source["status"], "observedGeneration", 1),
                                (source["status"]["conditions"][0], "status", "False"),
                                (source["status"]["artifact"], "revision", "sha1:" + "e" * 40)):
            with self.subTest(key=key), patch.dict(obj, {key: value}), self.assertRaises(ValueError):
                check()
        bundle = self.output / "mpx" / self.pin["manifest"]
        extra = bundle / "extra.yaml"
        extra.write_bytes(b"kind: Service\n")
        with self.assertRaises(ValueError):
            check()
        extra.unlink()
        (bundle / "library.yaml").write_bytes(b"kind: Service\n")
        with self.assertRaises(ValueError):
            check()

    def rollout(self, files, commit):
        controller = json.loads(files[Path("controller.json")])
        controller["metadata"]["generation"] = 3
        controller["spec"]["suspend"] = False
        controller["status"] = dict(observedGeneration=3, lastAppliedRevision="sha1:" + commit,
                                    lastAttemptedRevision="sha1:" + commit,
                                    conditions=[dict(type="Ready", status="True", observedGeneration=3)])
        deployment = dict(metadata=dict(name="library-mpx", namespace="mpx", generation=4, uid="deployment"),
                          status=dict(observedGeneration=4, replicas=1, readyReplicas=1,
                                      updatedReplicas=1, availableReplicas=1))
        rs = dict(metadata=dict(uid="rs", ownerReferences=[dict(uid="deployment", controller=True)]))
        container = dict(name="mpx", ready=True, imageID=self.pin["image"])
        node = self.approval["evidence"]["storage"]["node"]
        ready = dict(type="Ready", status="True")
        pod = dict(metadata=dict(namespace="mpx", ownerReferences=[dict(uid="rs", controller=True)]),
                   spec=dict(nodeName=node), status=dict(phase="Running", conditions=[ready],
                                                         containerStatuses=[container]))
        summary = controller["metadata"]["annotations"].get("mpx.local/observability") == "summary"
        containers = [dict(name="mpx", env=flux.deploy.library_env(summary))]
        deployment["spec"] = dict(template=dict(spec=dict(containers=deepcopy(containers))))
        pod["spec"]["containers"] = containers
        for obj in (pod, deployment):
            obj["metadata"]["annotations"] = {"mpx.local/version": controller["metadata"]["annotations"]["mpx.local/version"]}
        snapshot = dict(controller=controller, deployment=deployment, replicaSets=[rs], pods=[pod],
                        healthExit=0, proxy=dict(ok=True, result=dict(items=[], next=None)))
        return snapshot

    def test_ready_requires_current_revision_owned_pod_digest_and_proxy(self):
        self.approval["evidence"]["owners"] = dict.fromkeys(flux.deploy.KINDS, ["kustomize-controller"])
        self.seal()
        files = self.plan()
        commit = "e" * 40
        snapshot = self.rollout(files, commit)
        controller, deployment = snapshot["controller"], snapshot["deployment"]
        rs, pod = snapshot["replicaSets"][0], snapshot["pods"][0]
        ready, container = pod["status"]["conditions"][0], pod["status"]["containerStatuses"][0]
        node = self.approval["evidence"]["storage"]["node"]
        flux.check_rollout(snapshot, files, commit, node)
        for obj, key, value in ((controller["status"], "lastAppliedRevision", "old"),
                                (controller["spec"], "suspend", True),
                                (controller["spec"], "patches", [{}]),
                                (controller["spec"]["sourceRef"], "namespace", "elsewhere"),
                                (deployment["status"], "availableReplicas", 0),
                                (container, "imageID", "wrong"), (container, "ready", False),
                                (pod["metadata"], "annotations", {"mpx.local/version": "wrong"}),
                                (deployment["metadata"], "annotations", {}),
                                (ready, "status", "False"), (ready, "status", "Unknown"),
                                (pod["status"], "conditions", []), (pod["status"], "conditions", [ready, ready]),
                                (pod["spec"], "nodeName", "other-node"), (pod, "spec", {}),
                                (rs["metadata"], "deletionTimestamp", "2026-01-01T00:00:00Z"),
                                (rs["metadata"], "uid", "foreign"), (snapshot, "pods", [pod, pod]),
                                (snapshot, "healthExit", 1), (snapshot, "proxy", {"ok": True})):
            with self.subTest(key=key), patch.dict(obj, {key: value}), self.assertRaises(ValueError):
                flux.check_rollout(snapshot, files, commit, node)

    def test_rollback_checks_known_good_bundle_topology_and_rehearsal(self):
        current = json.loads(self.plan()[Path("controller.json")])
        current["status"] = dict(lastAttemptedRevision="sha1:" + "c" * 40, conditions=[])
        current_version = current["metadata"]["annotations"]["mpx.local/version"]
        state, media = fixture(self.root)
        backup, restored = self.root / "backup", self.root / "restored"
        digest = flux.recovery.backup(state, media, backup, current_version, quiesced=True)
        flux.recovery.restore(backup, digest, current_version, restored)

        self.stage = self.root / "prior"
        self.stage.mkdir()
        self.make_release("d" * 40, "e" * 40, "0.1.0")
        evidence = self.approval["evidence"]
        evidence["owners"] = dict.fromkeys(flux.deploy.KINDS, ["kustomize-controller"])
        self.seal()
        files = self.plan()
        commit = "f" * 40
        flux.write_plan(self.output, {p: data for p, data in files.items() if p.parts[0] == "mpx"})
        source = dict(apiVersion="source.toolkit.fluxcd.io/v1", kind="GitRepository",
                      metadata=dict(name="offline", namespace="control", generation=9),
                      spec=dict(ref=dict(commit=commit), suspend=False), status=dict(observedGeneration=9,
                      artifact=dict(revision="sha1:" + commit),
                      conditions=[dict(type="Ready", status="True", observedGeneration=9)]))
        source_path, review = self.root / "source-status", self.root / "decision"
        decision = dict(format="MPXROLLBACK1", drained=True, compatible=True, backupSha256=digest,
                        storage=deepcopy(evidence["storage"]), approvalSha256=self.digest, suspended=current,
                        knownGood=dict(revision=commit, pinCommit=self.approval["pinCommit"],
                                       image=self.pin["image"], manifest=self.pin["manifest"], version="0.1.0"))

        def run(checksum=None, rollout=None):
            review.write_bytes(flux.encode(decision))
            source_path.write_bytes(flux.encode(source))
            args = ["--approval", self.approval_file, "--approved-sha256", self.digest, "--pin", self.pin_file,
                    "--stage", self.stage, "--check", self.output, "--source-status", source_path,
                    "--revision", commit, "--rollback", review, "--rollback-sha256",
                    checksum or flux.sha(review.read_bytes()), "--backup", backup, "--restored", restored]
            if rollout is not None:
                snapshot = self.root / "rollout"
                snapshot.write_bytes(flux.encode(rollout))
                args.extend(["--rollout", snapshot])
            with redirect_stdout(StringIO()) as out:
                flux.main(list(map(str, args)))
            if rollout is not None:
                self.assertIn("rollout evidence matches", out.getvalue())
            self.assertIn("rollback evidence matches", out.getvalue())

        run()
        live = self.rollout(files, commit)
        run(rollout=live)
        with patch.dict(live["pods"][0]["spec"], nodeName="other"), self.assertRaises(ValueError):
            run(rollout=live)
        with patch.dict(live, healthExit=1), self.assertRaises(ValueError):
            run(rollout=live)
        self.assertTrue(json.loads(files[Path("controller.json")])["spec"]["suspend"])
        self.assertFalse((self.output / "controller.json").exists())
        with self.assertRaisesRegex(ValueError, "Unapproved rollback"):
            run("0" * 64)
        # Re-approve the modified record in run(). A valid record digest
        # alone does not establish that the suspended render is consistent.
        annotations = current["metadata"]["annotations"]
        for obj, key, value in (
                (current["spec"], "path", "./mpx/" + "0" * 64),
                (annotations, "mpx.local/image", "localhost/mpx@sha256:" + "1" * 64),
                (annotations, "mpx.local/version", "9.9.9")):
            with self.subTest(render=key), patch.dict(obj, {key: value}), self.assertRaisesRegex(
                    ValueError, "signed render"):
                run()
        for obj, key, value in (
                (decision, "drained", False), (decision, "compatible", 1), (decision, "backupSha256", "0"*64),
                (decision["storage"], "node", "other"), (decision["knownGood"], "image", "tag"),
                (decision["knownGood"], "revision", "b"*40), (source["spec"], "ref", {"branch": "main"}),
                (current["spec"], "suspend", False), (current["spec"], "prune", True),
                (current["spec"], "serviceAccountName", "other"), (current["metadata"], "namespace", "other"),
                (current["status"], "conditions", [dict(type="Reconciling", status="True")]),
                (current["status"], "conditions", [dict(type="Reconciling", status="Unknown")]),
                (current["status"], "conditions", {}), (current["status"], "conditions", [{}]),
                (current["metadata"]["annotations"], "mpx.local/image", self.pin["image"]),
                (current["metadata"]["annotations"], "mpx.local/version", "9.9.9")):
            with self.subTest(key=key), patch.dict(obj, {key: value}), self.assertRaises(ValueError):
                run()
        for owners, enforced in ((["mpx-development"], True), (["kustomize-controller"], False)):
            with patch.dict(evidence, owners=dict.fromkeys(flux.deploy.KINDS, owners), policyEnforced=enforced):
                self.seal()
                decision["approvalSha256"] = self.digest
                with self.assertRaises(ValueError):
                    run()
        self.seal()
        decision["approvalSha256"] = self.digest
        (restored / "catalog/playlists-v1/lists.json").write_bytes(b"[]")
        with self.assertRaisesRegex(ValueError, "Restored state"):
            run()

    def test_workload_version_must_match_staged_oci_even_if_render_is_pinned(self):
        self.stage = self.root / "other-version"
        self.stage.mkdir()
        self.make_release("d" * 40, "e" * 40, "8.1.0")
        self.pin["manifest"] = flux.sha(flux.TEMPLATE.read_bytes().replace(b"@IMAGE@", self.pin["image"].encode()))
        self.approval["evidence"] = evidence(self.pin)
        self.seal()
        with self.assertRaisesRegex(ValueError, "signed render"):
            self.plan()

    def test_rollback_requires_previous_approval_and_original_stage(self):
        previous = self.plan()
        first = self.stage
        original = self.pin, self.approval, self.digest
        self.stage = self.root / "later"
        self.stage.mkdir()
        self.make_release("c" * 40, "d" * 40)
        self.assertNotEqual(self.plan(), previous)
        with self.assertRaises(ValueError):
            flux.plan(self.approval_file, original[2], self.pin_file, self.stage)
        self.pin, self.approval, self.digest = original
        self.pin_file.write_bytes(flux.encode(self.pin))
        self.approval_file.write_bytes(flux.encode(self.approval))
        with self.assertRaises(ValueError):
            self.plan()
        self.stage = first
        self.assertEqual(self.plan(), previous)


if __name__ == "__main__":
    unittest.main()
