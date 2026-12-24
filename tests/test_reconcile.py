from copy import deepcopy
import json
from unittest import TestCase, mock

from deploy import reconcile as r


class DeliveryTests(TestCase):
    def setUp(self):
        self.pin = dict(source='a'*40, image='localhost/mpx@sha256:'+'f'*64, manifest='b'*64, archive='c'*64)
        meta = dict(labels=r.LABELS, namespace='mpx', name=r.NAME)
        self.policy = dict(kind='NetworkPolicy', metadata=meta, spec=dict(
            podSelector=dict(matchLabels=r.LABELS), policyTypes=['Ingress','Egress'], ingress=[], egress=[]))
        c = dict(image=self.pin['image'], securityContext=dict(capabilities=dict(drop=['ALL'])))
        spec = dict(containers=[c], automountServiceAccountToken=False)
        self.deploy = dict(kind='Deployment', metadata=meta, spec=dict(
            replicas=1, template=dict(metadata=dict(labels=r.LABELS), spec=spec)))

    def test_pin_only_accepts_full_digests(self):
        self.assertEqual(r.read_pin(json.dumps(self.pin)), self.pin)
        for key, value in [('image','localhost/mpx:latest'), ('source','HEAD'), ('manifest',''), ('other',True)]:
            with self.assertRaises(ValueError):
                r.read_pin(json.dumps(dict(self.pin, **{key:value})))

    def test_reject_unsigned_or_substituted_content(self):
        with mock.patch.object(r,'execute',return_value=b'changed'):
            with self.assertRaisesRegex(ValueError,'differs'):
                r.render(self.pin)
        with self.assertRaises(ValueError):
            r.verify_git('main', '/absent')

    def test_negative_admission(self):
        for extra in (dict(ports=[{}]), dict(envFrom=[{}]), dict(args=['sh']),
                      dict(securityContext=dict(privileged=True,capabilities=dict(drop=['ALL'])))):
            altered = deepcopy(self.deploy)
            altered['spec']['template']['spec']['containers'][0].update(extra)
            with self.assertRaises(ValueError):
                r.verify(self.deploy, altered)
        altered = deepcopy(self.policy)
        altered['spec']['ingress'] = [{}]
        with self.assertRaises(ValueError):
            r.verify(self.policy, altered)

    @mock.patch.object(r,'preflight')
    def test_admission_then_policy_before_deployment(self, _):
        log, live = [], {}
        def request(cmd, obj=None):
            if obj:
                dry = '--dry-run=server' in cmd
                kind = obj['kind'].lower()
                log.append((kind, dry))
                if not dry:
                    live[kind] = obj
                return obj
            return live.get(cmd.split()[1])
        r.reconcile([self.policy,self.deploy], request, True)
        self.assertEqual(log, [('networkpolicy',True),('deployment',True),
                               ('networkpolicy',False),('deployment',False)])
        with self.assertRaisesRegex(ValueError, 'adopt'):
            r.reconcile([self.policy,self.deploy], request, True)

    def test_preflight_rejects_missing_namespace_policy(self):
        with self.assertRaises(ValueError):
            r.preflight(lambda _: dict(metadata=dict(labels={})))

    def test_exact_mounts_context_and_container(self):
        spec = self.deploy['spec']['template']['spec']
        spec['securityContext'] = {'fsGroup':65532}
        spec['containers'][0]['volumeMounts'] = [dict(mountPath='/data', name='media', readOnly=True)]
        r.verify_pod(spec, dict(spec,nodeName='target',priority=0), 'target')
        for field in ('mount','group','init','node','account'):
            altered = deepcopy(spec)
            altered['nodeName'] = 'target'
            if field == 'mount':
                altered['containers'][0]['volumeMounts'][0]['subPath'] = 'other'
            elif field == 'group':
                altered['securityContext']['supplementalGroups'] = [0]
            elif field == 'init':
                altered['initContainers'] = [{}]
            elif field == 'node':
                altered['nodeName'] = 'other'
            else:
                altered['serviceAccountName'] = 'other'
            with self.subTest(field=field), self.assertRaises(ValueError):
                r.verify_pod(spec, altered, 'target')

    def test_ownership_and_exclusive_writer(self):
        entry = dict(manager=r.MANAGER, operation='Apply', fieldsV1={'f:spec':{}})
        obj = deepcopy(self.deploy)
        obj['metadata']['managedFields'] = [entry]
        r.owner(obj)
        obj['metadata']['managedFields'].append(dict(entry, manager='other'))
        with self.assertRaises(ValueError):
            r.owner(obj)
        import tempfile
        from pathlib import Path
        with tempfile.TemporaryDirectory() as tmp:
            with mock.patch.object(r, 'OPERATOR_LOCK', Path(tmp)/'exclusive.lock'):
                with r.single_writer():
                    with self.assertRaises(BlockingIOError), r.single_writer():
                        self.fail('Second writer entered')
                with r.single_writer():
                    pass

    def test_private_storage_roots_and_binding(self):
        import os
        import tempfile
        from pathlib import Path
        local = {'node':'target', 'hostname':'label', 'class':'dedicated',
                 'mpx-media':['/samples','pv1','claim1'], 'mpx-catalog':['/state','pv2','claim2']}
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp)/'policy'
            path.touch(mode=0o600)
            with mock.patch.dict(os.environ, MPX_STORAGE_FILE=str(path)):
                path.write_text(json.dumps(local))
                self.assertEqual(r.storage_inputs(), local)
                for other in ('/samples','/samples/sub','/','../samples'):
                    bad = deepcopy(local)
                    bad['mpx-catalog'][0] = other
                    path.write_text(json.dumps(bad))
                    with self.assertRaises(ValueError):
                        r.storage_inputs()
        name = 'mpx-media'
        modes = ['ReadOnlyMany']
        claim = dict(status=dict(phase='Bound'),metadata=dict(uid='claim1'),
                     spec=dict(accessModes=modes, volumeName=name, storageClassName='dedicated'))
        affinity = dict(required=dict(nodeSelectorTerms=[dict(matchExpressions=[
            dict(key='kubernetes.io/hostname',operator='In',values=['label'])])]))
        pv = dict(status=claim['status'],metadata=dict(uid='pv1'),spec=dict(
            persistentVolumeReclaimPolicy='Retain', storageClassName='dedicated',
            claimRef=dict(name=name,namespace='mpx',uid='claim1'),nodeAffinity=affinity,
            local=dict(path='/samples'),accessModes=modes))
        r.binding(name,modes[0],claim,pv,local)
        for change in [dict(local=dict(path='/state')), dict(nodeAffinity={}),
                       dict(storageClassName='different'), dict(persistentVolumeReclaimPolicy='Delete'),
                       dict(claimRef=dict(name=name,namespace='mpx',uid='someone'))]:
            with self.assertRaises(ValueError):
                r.binding(name,modes[0],claim,dict(pv,spec=dict(pv['spec'],**change)),local)

    @mock.patch.object(r,'binding')
    @mock.patch.object(r,'storage_inputs',return_value={'node':'target'})
    def test_additive_network_grant_denied_before_writes(self, *_):
        policy = deepcopy(self.policy)
        policy['metadata']['name'] = 'grant'
        policy['spec']['podSelector'] = {}
        def request(cmd, item=None):
            self.assertTrue(cmd.startswith('get '))
            if cmd == 'get namespace mpx':
                return dict(metadata=dict(labels={'pod-security.kubernetes.io/enforce':'restricted'}),
                            status=dict(phase='Active'))
            return dict(items=[policy] if cmd == 'get networkpolicies' else [])
        with self.assertRaisesRegex(ValueError, 'policy'):
            r.reconcile([self.policy,self.deploy],request,True)

    @mock.patch.object(r, 'preflight', return_value='target')
    def test_running_pod_requires_expected_owner_and_digest(self, _):
        deployment = deepcopy(self.deploy)
        deployment['metadata']['uid'] = 'workload'
        status = dict(ready=True,name='mpx',imageID=self.pin['image'])
        rs = dict(metadata=dict(uid='owned',ownerReferences=[dict(controller=True,uid='workload')]))
        pod = dict(metadata=dict(labels=dict(r.LABELS,**{'pod-template-hash':'example'}),
                    ownerReferences=[dict(controller=True,uid='owned')]),
                   status=dict(containerStatuses=[status]),
                   spec=dict(deepcopy(deployment['spec']['template']['spec']),nodeName='target'))
        def request(command):
            return {'networkpolicy':self.policy,'deployment':deployment,
                    'replicasets':dict(items=[rs]),'pods':dict(items=[pod])}[command.split()[1]]
        items = [self.policy,self.deploy]
        r.verify_running(request,items)
        for target, key, bad in [(status,'ready',False),(status,'imageID','bad'),
                                 (pod['metadata'],'ownerReferences',[]),
                                 (rs['metadata'],'uid','unknown'),
                                 (pod['spec'],'initContainers',[{}])]:
            with self.subTest(field=key), mock.patch.dict(target,{key:bad}), self.assertRaises(ValueError):
                r.verify_running(request,items)
