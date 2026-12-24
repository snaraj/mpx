from copy import deepcopy
import hashlib
import json
from pathlib import Path
import subprocess
import tempfile
from unittest import TestCase, mock

from deploy import reconcile as r


class DeliveryTests(TestCase):
    def setUp(self):
        self.pin = dict(source='a'*40, image='localhost/mpx@sha256:'+'f'*64, manifest='b'*64, archive='c'*64)
        meta = dict(labels=r.LABELS, namespace='mpx', name=r.NAME)
        self.policy = dict(apiVersion='networking.k8s.io/v1', kind='NetworkPolicy', metadata=meta, spec=dict(
            podSelector=dict(matchLabels=r.LABELS), policyTypes=['Ingress','Egress'], ingress=[], egress=[]))
        c = dict(name='mpx', image=self.pin['image'], imagePullPolicy='Never', workingDir='/app',
                 command=['/app/mpx'], env=[dict(name='TMPDIR', value='/tmp'), dict(name='HOME', value='/tmp')],
                 readinessProbe=dict(exec=dict(command=['/app/mpx', 'health']), periodSeconds=15,
                                     timeoutSeconds=5, failureThreshold=3),
                 securityContext=dict(capabilities=dict(drop=['ALL'])))
        spec = dict(containers=[c], automountServiceAccountToken=False)
        self.deploy = dict(apiVersion='apps/v1', kind='Deployment', metadata=meta, spec=dict(
            replicas=1, template=dict(metadata=dict(labels=r.LABELS), spec=spec)))

    def test_pin_only_accepts_full_digests(self):
        self.assertEqual(r.read_pin(json.dumps(self.pin)), self.pin)
        for key, value in [('image','localhost/mpx:latest'), ('source','HEAD'), ('manifest',''),
                           ('archive', '0'*63), ('archive', None), ('image', True), ('other',True)]:
            with self.assertRaises(ValueError):
                r.read_pin(json.dumps(dict(self.pin, **{key:value})))
        with self.assertRaises(ValueError):
            r.read_pin('{"source":"other",'+json.dumps(self.pin)[1:])

    def test_render_rejects_runtime_overrides_even_with_matching_pin(self):
        raw = b'rendered chart'
        pin = dict(self.pin, manifest=hashlib.sha256(raw).hexdigest())

        def render():
            items = [self.policy, self.deploy]
            parsed = '\n'.join(map(json.dumps, items)).encode()
            with mock.patch.object(r, 'execute', side_effect=[raw, parsed]):
                return r.render(pin)

        self.assertEqual(render(), [self.policy, self.deploy])
        container = self.deploy['spec']['template']['spec']['containers'][0]
        for extra in (dict(command=['/usr/bin/python3']), dict(args=['serve']), dict(env=[]),
                      dict(imagePullPolicy='Always'), dict(workingDir='/tmp'), dict(image='other'),
                      dict(readinessProbe=dict(container['readinessProbe'], exec=dict(command=['/app/mpx','check'])))):
            with mock.patch.dict(container, extra), self.assertRaises(ValueError):
                render()

    def test_health_and_real_proxy_page_required(self):
        good = b'{"ok":true,"result":{"items":[],"next":null}}\n'
        with mock.patch.object(r, 'execute', side_effect=[b'', good]) as execute:
            r.verify_resident('fixture')
        self.assertEqual(execute.call_args_list, [
            mock.call('fixture', 'run', 'kubectl -n mpx exec deployment/library-mpx -c mpx -- /app/mpx health',
                      timeout=15),
            mock.call('fixture', 'run', 'kubectl -n mpx exec -i deployment/library-mpx -c mpx -- /app/mpx proxy',
                      data=b'{"op":"search","after":9223372036854775807,"limit":1}\n', timeout=15)])
        for bad in (good.rstrip(), good + good, b'{"ok":true}\n', good.replace(b'true', b'1'),
                    good.replace(b'[]', b'[{}]'), b' ' * 300 + good):
            with mock.patch.object(r, 'execute', side_effect=[b'', bad]), self.assertRaises(ValueError):
                r.verify_resident('fixture')

    def test_promotion_binds_signed_source_and_successful_smoke_to_archive(self):
        with mock.patch.object(r, 'execute', side_effect=[b'fixture archive', b'']) as execute:
            r.promote('fixture', self.pin)
        source = self.pin['source']
        checksum = hashlib.sha256(b'fixture archive').hexdigest()
        first, second = execute.call_args_list
        self.assertEqual(first, mock.call('git', '--no-replace-objects', 'archive', '--format=tar', source))
        self.assertEqual(second.args, ('fixture', 'run', '/bin/sh -s -- '+source+' '+checksum+' '+
                                       self.pin['archive']+' '+self.pin['image']))
        script = second.kwargs['data'].decode().replace('sudo -n ', 'operator ')
        self.assertNotIn('sudo', script)
        # Run the stage selection and gating logic with no actual transport,
        # privileged command, cluster, or image store.
        harness = r'''
sha256sum() {
  read -r digest file
  case "$file" in
    source.tar) test "$digest" = "$source_hash" && test "$(cat "$file")" = source ;;
    image.tar) test "$digest" = "$image_hash" && test "$(cat "$file")" = image ;;
    *) return 1 ;;
  esac
}
operator() {
  case "$*" in
    'ctr -n mpx-dev images ls') test "$present" = yes && echo "$reference type ${reference#*@}" ;;
    'ctr -n k8s.io images import --digests --local image.tar') : > imported ;;
    'ctr -n k8s.io images ls')
      echo "localhost/mpx:$revision type ${reference#*@}"
      echo "$reference type ${reference#*@}" ;;
    'crictl inspecti '*) echo inspected ;;
    *) return 1 ;;
  esac
}
jq() { grep -qx inspected; }
'''
        fields = [source, checksum, self.pin['archive'], self.pin['image']]
        for failure in ('', 'missing', 'wrong-pin', 'changed-source', 'changed-image', 'unregistered'):
            with self.subTest(failure=failure), tempfile.TemporaryDirectory() as home:
                stage = Path(home)/'.local/share/mpx/builds'/(source+'.abcdefgh')
                stage.mkdir(parents=True)
                (stage/'source.tar').write_text('bad' if failure == 'changed-source' else 'source')
                (stage/'image.tar').write_text('bad' if failure == 'changed-image' else 'image')
                if failure != 'missing':
                    marker = ['different', *fields[1:]] if failure == 'wrong-pin' else fields
                    (stage/'smoke.ok').write_text('\n'.join(marker)+'\n')
                env = dict(HOME=home, PATH='/usr/bin:/bin', revision=source, source_hash=checksum,
                           image_hash=self.pin['archive'], reference=self.pin['image'],
                           present='no' if failure == 'unregistered' else 'yes')
                proc = subprocess.run(['/bin/sh', '-c', harness+script, 'promote', *fields],
                                      env=env, cwd=home, capture_output=True, timeout=5)
                self.assertEqual(proc.returncode == 0, not failure)
                self.assertEqual((stage/'imported').exists(), not failure)

    def test_reject_unsigned_or_substituted_content(self):
        with mock.patch.object(r,'execute',return_value=b'changed'):
            with self.assertRaisesRegex(ValueError,'differs'):
                r.render(self.pin)
        with self.assertRaises(ValueError):
            r.verify_git('main', '/absent')

    def test_only_signed_source_and_its_signed_pin_child_can_promote(self):
        revision = 'd'*40
        source = self.pin['source']
        for failure in ('', 'pin', 'source', 'parent', 'changes'):
            with self.subTest(failure=failure):
                signed = []

                def git(*args):
                    if 'verify-commit' in args:
                        self.assertEqual(args[:4], ('-c', 'gpg.format=ssh', '-c',
                                                   'gpg.ssh.allowedSignersFile=/policy'))
                        signed.append(args[-1])
                        if (failure == 'pin' and args[-1] == revision or
                                failure == 'source' and args[-1] == source):
                            raise subprocess.CalledProcessError(1, 'fixture')
                        return ''
                    if args[0] == 'rev-parse':
                        return 'shared tree'
                    if args[0] == 'status':
                        return ''
                    if args[0] == 'show':
                        self.assertEqual(args[1], revision+':'+r.PIN)
                        return json.dumps(self.pin)
                    if args[0] == 'rev-list':
                        return revision+' '+('e'*40 if failure == 'parent' else source)
                    if args[0] == 'diff':
                        return r.PIN + ('\nsrc/main.rs' if failure == 'changes' else '')
                    self.fail('Unexpected Git operation')

                with mock.patch.object(r, 'git', side_effect=git), mock.patch.object(Path, 'is_file', return_value=True):
                    if failure:
                        with self.assertRaises((ValueError, subprocess.CalledProcessError)):
                            r.verify_git(revision, '/policy')
                    else:
                        self.assertEqual(r.verify_git(revision, '/policy'), self.pin)
                        self.assertEqual(signed, [revision, source])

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
        with tempfile.TemporaryDirectory() as tmp:
            with mock.patch.object(r, 'OPERATOR_LOCK', Path(tmp)/'exclusive.lock'):
                with r.single_writer():
                    with self.assertRaises(BlockingIOError), r.single_writer():
                        self.fail('Second writer entered')
                with r.single_writer():
                    pass

    def test_private_storage_roots_and_binding(self):
        import os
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
        deployment['metadata'].update(uid='workload', generation=4)
        deployment['status'] = dict(observedGeneration=4, replicas=1, readyReplicas=1,
                                    updatedReplicas=1, availableReplicas=1)
        annotations = {'mpx.local/version': '1.2.3'}
        for workload in [deployment, self.deploy]:
            workload['spec']['template']['metadata']['annotations'] = annotations.copy()
        status = dict(ready=True,name='mpx',imageID=self.pin['image'])
        rs = dict(metadata=dict(uid='owned',ownerReferences=[dict(controller=True,uid='workload')]))
        pod = dict(metadata=dict(annotations=annotations.copy(), labels=dict(r.LABELS,**{'pod-template-hash':'example'}),
                    ownerReferences=[dict(controller=True,uid='owned')]),
                   status=dict(phase='Running', conditions=[dict(type='Ready', status='True')], containerStatuses=[status]),
                   spec=dict(deepcopy(deployment['spec']['template']['spec']),nodeName='target'))
        def request(command):
            return {'networkpolicy':self.policy,'deployment':deployment,
                    'replicasets':dict(items=[rs]),'pods':dict(items=[pod])}[command.split()[1]]
        items = [self.policy,self.deploy]
        r.verify_running(request,items)
        for target, key, bad in [(status,'ready',False),(status,'imageID','bad'),
                                 (pod['metadata'],'ownerReferences',[]),
                                 (rs['metadata'],'uid','unknown'),
                                 (rs['metadata'],'deletionTimestamp','now'),
                                 (deployment['status'],'observedGeneration',3),
                                 (deployment['metadata'],'deletionTimestamp','now'),
                                 (pod['metadata'],'annotations',{'mpx.local/version':'wrong'}),
                                 (pod['metadata'],'deletionTimestamp','now'),
                                 (pod['status'],'conditions',[dict(type='Ready',status='False')]),
                                 (pod['status'],'phase','Pending'),
                                 (pod['spec'],'initContainers',[{}])]:
            with self.subTest(field=key), mock.patch.dict(target,{key:bad}), self.assertRaises(ValueError):
                r.verify_running(request,items)
