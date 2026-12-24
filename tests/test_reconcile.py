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
