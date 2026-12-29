"""Operator-run private development reconciliation. Only signed local Git objects.

Set MPX_EXPECTED_IMAGE to the previous full pinned reference for a guarded
channel update. Both admissions accept that reference or an already applied
target. Leave it unset for ordinary reconciliation and initial installation.
"""
import argparse
from contextlib import contextmanager
from copy import deepcopy
import fcntl
import stat
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import time

ROOT = Path(__file__).resolve().parents[1]
PIN = 'deploy/library.json'
IMAGE_REF = r'localhost/mpx@sha256:[a-f0-9]{64}'
NAME = 'library-mpx'
MANAGER = 'mpx-development'
OPERATOR_LOCK = f'/tmp/mpx-library-operator-{os.getuid()}.lock'
KINDS = {'NetworkPolicy': 'networking.k8s.io/v1', 'Deployment': 'apps/v1'}
LABELS = {'app.kubernetes.io/name': 'mpx', 'app.kubernetes.io/instance': 'library'}


def require(ok, message):
    if not ok:
        raise ValueError(message)


def execute(*args, data=b'', timeout=45):
    return subprocess.run(args, cwd=ROOT, input=data, capture_output=True,
                          check=True, timeout=timeout).stdout


def git(*args):
    return execute('git', '--no-replace-objects', *args).decode().strip()


def unique(pairs):
    obj = dict(pairs)
    require(len(obj) == len(pairs), 'Duplicate JSON field')
    return obj


def read_pin(raw):
    pin = json.loads(raw, object_pairs_hook=unique)
    keys = {'source', 'image', 'manifest', 'archive'}
    require(isinstance(pin, dict) and set(pin) in (keys, keys | {'observability'}), 'Missing deployment pin')
    summary_enabled(pin)
    for key, pattern in [('source', '[a-f0-9]{40}'), ('image', IMAGE_REF),
                         ('manifest', '[a-f0-9]{64}'), ('archive', '[a-f0-9]{64}')]:
        require(isinstance(pin[key], str) and re.fullmatch(pattern, pin[key]), 'Invalid '+key)
    return pin


def verify_git(revision, signers):
    require(re.fullmatch('[a-f0-9]{40}', revision) and Path(signers).is_absolute()
            and Path(signers).is_file(), 'Explicit revision and signer policy required')
    require(git('rev-parse', 'HEAD^{tree}') == git('rev-parse', revision+'^{tree}') and
            not git('status', '--porcelain'), 'Checkout differs from approved tree')
    def signed(commit):
        git('-c', 'gpg.format=ssh', '-c', 'gpg.ssh.allowedSignersFile='+signers,
            'verify-commit', commit)
    signed(revision)
    pin = read_pin(git('show', revision+':'+PIN))
    require(git('rev-list', '--parents', '-n1', revision).split() == [revision, pin['source']]
            and git('diff', '--name-only', pin['source'], revision) == PIN,
            'Expected only a pin update after the tested source')
    signed(pin['source'])
    return pin


def summary_enabled(pin):
    if 'observability' not in pin:
        return False
    require(pin['observability'] == 'summary', 'Unexpected observability mode')
    return True


def library_env(summary):
    env = [dict(name='TMPDIR', value='/tmp'), dict(name='HOME', value='/tmp')]
    if summary:
        env.append(dict(name='MPX_OBSERVABILITY', value='summary'))
    return env


def render(pin):
    summary = summary_enabled(pin)
    options = ['--set-string', 'observability.mode=summary'] if summary else []
    raw = execute('helm', 'template', 'library', 'deploy/mpx', '--namespace', 'mpx',
                  '--set-string', 'storage=library', '--set-string', 'image='+pin['image'], *options)
    require(hashlib.sha256(raw).hexdigest() == pin['manifest'], 'Chart render differs from Git pin')
    items = [json.loads(line) for line in execute('yq', 'ea', '-o=json', '-I=0', '.', '-', data=raw).splitlines()]
    require([x['kind'] for x in items] == list(KINDS), 'Unexpected rendered resource set')
    for item in items:
        meta = item['metadata']
        require(item['apiVersion'] == KINDS[item['kind']] and meta['name'] == NAME
                and meta['namespace'] == 'mpx' and meta['labels'] == LABELS, 'Unexpected target')
    container, = items[1]['spec']['template']['spec']['containers']
    require(container['image'] == pin['image'] and container['imagePullPolicy'] == 'Never'
            and container['name'] == 'mpx' and container['workingDir'] == '/app'
            and container['command'] == ['/app/mpx'] and 'args' not in container
            and 'envFrom' not in container and container['env'] == library_env(summary)
            and container['readinessProbe'] == dict(
                exec=dict(command=['/app/mpx', 'health']), periodSeconds=15,
                timeoutSeconds=5, failureThreshold=3), 'Unexpected deployment runtime')
    return items


def matches(expected, actual):
    if isinstance(expected, dict):
        return isinstance(actual, dict) and all(k in actual and matches(v, actual[k]) for k, v in expected.items())
    if isinstance(expected, list):
        return isinstance(actual, list) and len(expected) == len(actual) and all(
            matches(a, b) for a, b in zip(expected, actual))
    return type(expected) is type(actual) and expected == actual


def verify_pod(expected, actual, node=None):
    # Compare complete nested security contexts, volumes, mounts and container
    # definitions. Permit only known defaults added by the API server.
    normalized = deepcopy(actual)
    defaults = dict(dnsPolicy='ClusterFirst', restartPolicy='Always',
                    schedulerName='default-scheduler', terminationGracePeriodSeconds=30)
    if node is not None:
        require(normalized.get('nodeName') == node, 'Unexpected placement')
        defaults.update(serviceAccount='default', serviceAccountName='default', nodeName=node,
                        preemptionPolicy='PreemptLowerPriority', priority=0)
        allowed = [dict(effect='NoExecute', key='node.kubernetes.io/'+key,
                        operator='Exists', tolerationSeconds=300)
                   for key in ('not-ready', 'unreachable')]
        require(all(t in allowed for t in normalized.pop('tolerations', [])), 'Unexpected toleration')
    for key, value in defaults.items():
        require(normalized.pop(key, value) == value, 'Unexpected pod default')
    for c in normalized['containers']:
        require(c.pop('terminationMessagePath', '/dev/termination-log') == '/dev/termination-log'
                and c.pop('terminationMessagePolicy', 'File') == 'File'
                and c.get('readinessProbe', {}).pop('successThreshold', 1) == 1,
                'Unexpected container defaults')
    require(normalized == expected, 'Pod differs from approved workload')


def verify(item, live):
    require(live['metadata']['namespace'] == 'mpx' and live['metadata']['name'] == NAME
            and live['kind'] == item['kind'], 'Object identity changed')
    actual = live['spec']
    if item['kind'] == 'NetworkPolicy':
        actual = dict(actual, ingress=actual.get('ingress', []), egress=actual.get('egress', []))
        require(actual == item['spec'], 'Network isolation drift')
        return
    require(matches(item['spec'], actual), 'Deployment drift')
    require(matches(item['metadata'].get('annotations', {}), live['metadata'].get('annotations', {})),
            'Deployment annotations differ')
    require(actual['template']['metadata']['labels'] == LABELS, 'Unexpected selector')
    verify_pod(item['spec']['template']['spec'], actual['template']['spec'])


def binding(volume, access, claim, pv, local):
    path, identity, uid = local[volume]
    spec = pv['spec']
    binding = spec['claimRef']
    affinity = {'required': {'nodeSelectorTerms': [{'matchExpressions': [
        {'key': 'kubernetes.io/hostname', 'operator': 'In', 'values': [local['hostname']]}]}]}}
    require(claim['status']['phase'] == pv['status']['phase'] == 'Bound'
            and claim['spec']['volumeName'] == volume
            and spec['persistentVolumeReclaimPolicy'] == 'Retain'
            and spec['local']['path'] == path and spec['nodeAffinity'] == affinity
            and spec['storageClassName'] == claim['spec']['storageClassName'] == local['class']
            and binding['name'] == volume and binding['namespace'] == 'mpx'
            and pv['metadata']['uid'] == identity
            and binding['uid'] == claim['metadata']['uid'] == uid
            and spec['accessModes'] == claim['spec']['accessModes'] == [access],
            'Unexpected storage binding')


def storage_inputs():
    policy = Path(os.environ['MPX_STORAGE_FILE'])
    info = policy.lstat()
    require(policy.is_absolute() and stat.S_ISREG(info.st_mode) and info.st_uid == os.getuid()
            and info.st_mode & 0o077 == 0, 'Private operator storage policy required')
    profile = json.loads(policy.read_bytes())
    media, catalog = [Path(profile[key][0]) for key in ('mpx-media','mpx-catalog')]
    require(all(p.is_absolute() and '..' not in p.parts for p in (media, catalog))
            and not media.is_relative_to(catalog) and not catalog.is_relative_to(media)
            and profile['node'] and profile['hostname'] and profile['class'], 'Invalid storage boundary')
    return profile


def preflight(request):
    ns = request('get namespace mpx')
    require(ns['metadata']['labels'].get('pod-security.kubernetes.io/enforce') == 'restricted'
            and ns['status']['phase'] == 'Active', 'Restricted namespace required')
    local = storage_inputs()
    for volume, access in [('mpx-media', 'ReadOnlyMany'), ('mpx-catalog', 'ReadWriteOnce')]:
        binding(volume, access, request('get pvc '+volume), request('get pv '+volume), local)
    require(not request('get services')['items'] and not request('get rolebindings')['items'],
            'Unexpected service or namespace grant')
    for policy in request('get networkpolicies')['items']:
        if policy['metadata']['name'] != NAME:
            labels = policy['spec']['podSelector'].get('matchLabels', {})
            require(any(k in LABELS and LABELS[k] != value for k, value in labels.items()),
                    'Another policy may select the library')
    return local['node']


def verify_running(request, items):
    node = preflight(request)
    verify(items[0], request('get networkpolicy '+NAME))
    deployment = request('get deployment '+NAME)
    verify(items[1], deployment)
    meta, rollout = deployment['metadata'], deployment['status']
    require(not meta.get('deletionTimestamp') and type(meta['generation']) is int
            and type(rollout['observedGeneration']) is int
            and meta['generation'] == rollout['observedGeneration'] > 0
            and all(type(rollout[key]) is int and rollout[key] == 1
                    for key in ('replicas', 'updatedReplicas', 'availableReplicas', 'readyReplicas')),
            'Deployment has not converged')
    def owned(child, parent):
        refs = child['metadata'].get('ownerReferences', [])
        return len(refs) == 1 and refs[0].get('controller') and refs[0]['uid'] == parent['metadata']['uid']
    pods = request('get pods -l app.kubernetes.io/instance=library')['items']
    require(len(pods) == 1, 'Expected one library pod')
    pod = pods[0]
    rs = request('get replicasets -l app.kubernetes.io/instance=library')['items']
    require(any(not obj['metadata'].get('deletionTimestamp') and owned(pod, obj)
                and owned(obj, deployment) for obj in rs), 'Unexpected pod owner')
    ready = [c.get('status') for c in pod['status'].get('conditions', []) if c.get('type') == 'Ready']
    template = items[1]['spec']['template']['metadata']
    require(not pod['metadata'].get('deletionTimestamp') and pod['status'].get('phase') == 'Running'
            and ready == ['True'] and matches(template['annotations'], pod['metadata'].get('annotations', {})),
            'Pod readiness or version mismatch')
    labels = dict(pod['metadata']['labels'])
    require(labels.pop('pod-template-hash', None) and labels == LABELS, 'Unexpected pod labels')
    expected = items[1]['spec']['template']['spec']
    verify_pod(expected, pod['spec'], node)
    status = pod['status']['containerStatuses']
    require(len(status) == 1 and status[0]['ready'] is True and status[0]['name'] == 'mpx'
            and status[0]['imageID'].split('@')[-1] == expected['containers'][0]['image'].split('@')[1],
            'Running image or readiness mismatch')


def owner(old):
    fields = old['metadata'].get('managedFields', [])
    owners = [m for m in fields if 'f:spec' in m.get('fieldsV1', {})]
    require(owners and all(m['manager'] == MANAGER and m['operation'] == 'Apply' for m in owners)
            and not old['metadata'].get('ownerReferences') and old['metadata']['labels'] == LABELS,
            'Will not adopt an existing resource')


@contextmanager
def single_writer():
    # One operator workstation, one UID, all local MPX checkouts.
    fd = os.open(OPERATOR_LOCK, os.O_WRONLY | os.O_CREAT | os.O_NOFOLLOW | os.O_NONBLOCK, 0o600)
    try:
        st = os.fstat(fd)
        require(stat.S_ISREG(st.st_mode) and st.st_nlink == 1 and st.st_uid == os.getuid()
                and st.st_mode & 0o077 == 0, 'Unsafe lock file')
        fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
        yield
    finally:
        os.close(fd)


def deployment_image(item):
    require(isinstance(item, dict), 'Guarded deployment is missing')
    meta = item.get('metadata')
    require(item.get('kind') == 'Deployment' and isinstance(meta, dict) and
            meta.get('name') == NAME and meta.get('namespace') == 'mpx',
            'Unexpected guarded deployment')
    containers = item
    for key in ('spec', 'template', 'spec', 'containers'):
        containers = containers.get(key) if isinstance(containers, dict) else None
    require(isinstance(containers, list) and len(containers) == 1 and
            isinstance(containers[0], dict) and containers[0].get('name') == 'mpx',
            'Expected one MPX container')
    image = containers[0].get('image')
    require(isinstance(image, str) and re.fullmatch(IMAGE_REF, image), 'Invalid deployment image')
    return image


def admission(items, request, expected_image=None):
    # A guarded channel transition may resume a rollout that already wrote
    # the desired digest, but must never adopt a missing or divergent base.
    if expected_image is not None:
        require(isinstance(expected_image, str) and re.fullmatch(IMAGE_REF, expected_image),
                'Invalid expected image')
    preflight(request)
    plan = []
    for item in items:
        kind = item['kind']
        target = 'get '+kind.lower()+' '+NAME
        old = request(target+' --ignore-not-found --show-managed-fields')
        if kind == 'Deployment' and expected_image is not None:
            require(deployment_image(old) in (expected_image, deployment_image(item)),
                    'Deployment image differs from the guarded channel')
            # Bind both server dry-run and apply to the very read that passed
            # the image guard. A concurrent write must conflict, even on a
            # retry already at the desired digest. Never mutate the chart.
            version = old['metadata'].get('resourceVersion')
            require(isinstance(version, str) and version.strip('0') and version.isprintable()
                    and not any(c.isspace() for c in version), 'Invalid deployment resourceVersion')
            item = deepcopy(item)
            item['metadata']['resourceVersion'] = version
        if old:
            owner(old)
            if kind == 'NetworkPolicy':
                verify(item, old)
        cmd = 'apply --server-side --field-manager='+MANAGER+' -f -'
        verify(item, request(cmd+' --dry-run=server', item))
        plan.append((target, cmd, item))
    print('Admission passed for the policy and deployment', flush=True)
    return plan


def reconcile(items, request, apply, *, transport=None, pin=None, force_import=False, expected_image=None):
    plan = admission(items, request, expected_image)
    if not apply:
        return
    if pin is not None and (force_import or not image_cached(transport, pin['image'])):
        promote(transport, pin)
        # Import can take minutes. Recheck placement, ownership and admission
        # before writing. A verified cache hit uses the original plan once.
        plan = admission(items, request, expected_image)
    for target, cmd, item in plan:
        verify(item, request(cmd, item))
        verify(item, request(target))
        print(item['kind'], 'converged', flush=True)


def verify_image(transport, ref):
    # Query just this image. A CRI error, tag, ID or substring is never
    # evidence of a cache miss or permission to import an archive.
    require(re.fullmatch(IMAGE_REF, ref), 'Invalid image')
    raw = execute(transport, 'run', f"sudo -n crictl inspecti '{ref}'")
    reply = json.loads(raw, object_pairs_hook=unique)
    status = reply.get('status') if isinstance(reply, dict) else None
    digests = status.get('repoDigests') if isinstance(status, dict) else None
    require(isinstance(digests, list) and ref in digests and
            all(isinstance(d, str) and re.fullmatch(r'[^@\s]+@sha256:[a-f0-9]{64}', d) for d in digests),
            'Unable to verify pinned CRI image')


def image_cached(transport, ref):
    require(re.fullmatch(IMAGE_REF, ref), 'Invalid image')
    # Only a successful, exact-name containerd lookup can authorize import.
    # Emit an explicit miss remotely so empty/truncated transport output fails.
    command = f"""sudo -n ctr -n k8s.io images ls --quiet 'name=="{ref}"' && echo complete"""
    result = execute(transport, 'run', command)
    if result == b'complete\n':
        return False
    require(result == (ref+'\ncomplete\n').encode(), 'Unknown node image state')
    verify_image(transport, ref)
    return True


def promote(transport, pin):
    # The signed pin supplies only hex values and the exact MPX digest ref.
    require(re.fullmatch(IMAGE_REF, pin['image']), 'Invalid image')
    source = pin['source']
    checksum = hashlib.sha256(execute('git', '--no-replace-objects', 'archive', '--format=tar', source)).hexdigest()
    command = r"""
set -eu
cd "$HOME/.local/share/mpx/builds"
for stage in "$1".????????; do
  test -d "$stage" && test ! -L "$stage" || continue
  (
    cd "$stage" &&
    test -f source.tar && test ! -L source.tar &&
    test -f image.tar && test ! -L image.tar &&
    test -f smoke.ok && test ! -L smoke.ok &&
    printf '%s\n' "$1" "$2" "$3" "$4" | cmp -s - smoke.ok &&
    echo "$2  source.tar" | sha256sum --check --status &&
    echo "$3  image.tar" | sha256sum --check --status
  ) || continue
  cd "$stage"
  ref="$4"
  digest=${ref#*@}
  tag="localhost/mpx:$1"
  present() {
    rows=$(sudo -n ctr -n "$1" images ls "name==\"$2\"") || exit 1
    printf '%s\n' "$rows" | awk -v tag="$2" -v d="$digest" '$1==tag && $3==d {found=1}END{exit !found}'
  }
  present mpx-dev "$ref" || exit 1
  sudo -n ctr -n k8s.io images import --digests --local image.tar >/dev/null 2>&1
  present k8s.io "$tag" || exit 1
  if ! present k8s.io "$ref"; then
    sudo -n ctr -n k8s.io images tag "$tag" "$ref"
  fi
  present k8s.io "$ref" || exit 1
  exit 0
done
exit 1
"""
    execute(transport, 'run', f"/bin/sh -s -- {source} {checksum} {pin['archive']} '{pin['image']}'",
            data=command.encode(), timeout=150)
    verify_image(transport, pin['image'])
    print('Pinned ARM64 image verified in the node image store', flush=True)


def verify_resident(transport):
    target = ' deployment/'+NAME+' -c mpx -- /app/mpx '
    execute(transport, 'run', 'kubectl -n mpx exec'+target+'health', timeout=15)
    # Exercise the operator's stdio path with a guaranteed empty page.
    reply = execute(transport, 'run', 'kubectl -n mpx exec -i'+target+'proxy',
                    data=b'{"op":"search","after":9223372036854775807,"limit":1}\n', timeout=15)
    require(len(reply) <= 256 and reply.endswith(b'\n') and reply.count(b'\n') == 1,
            'Invalid proxy response')
    page = json.loads(reply)
    require(isinstance(page, dict) and page.get('ok') is True and
            page == {'ok': True, 'result': {'items': [], 'next': None}}, 'Invalid proxy response')


def run():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--apply', action='store_true', help='apply after admission checks')
    parser.add_argument('--watch', action='store_true', help='repeat until stopped or first failure')
    images = parser.add_mutually_exclusive_group()
    images.add_argument('--promote', action='store_true', help='import verified local image before rollout')
    images.add_argument('--ensure-image', action='store_true',
                        help='verify the pinned image and import only on a confirmed miss (requires --apply)')
    args = parser.parse_args()
    require(not args.promote or (args.apply and not args.watch), 'Use --promote with one rollout')
    require(not args.ensure_image or args.apply, 'Use --ensure-image with --apply')
    require(not args.watch or args.apply, 'Watch requires --apply')
    transport = os.environ['MPX_TRANSPORT']
    require(Path(transport).is_absolute() and os.access(transport, os.X_OK), 'Private transport required')

    def request(cmd, obj=None):
        body = json.dumps(obj).encode() if obj else b''
        raw = execute(transport, 'run', 'kubectl -n mpx '+cmd+' -o json', data=body)
        return json.loads(raw, object_pairs_hook=unique) if raw.strip() else None

    while True:
        pin = verify_git(os.environ['MPX_HEAD'], os.environ['MPX_SIGNERS'])
        items = render(pin)
        reconcile(items, request, args.apply, transport=transport,
                  pin=pin if args.promote or args.ensure_image else None, force_import=args.promote,
                  expected_image=os.environ.get('MPX_EXPECTED_IMAGE'))
        if args.apply:
            execute(transport, 'run', 'kubectl -n mpx rollout status deployment/'+NAME+' --timeout=180s',
                    timeout=200)
            verify_running(request, items)
            verify_resident(transport)
            print('Running server passed health and proxy checks', flush=True)
        if not args.watch:
            break
        time.sleep(120)


if __name__ == '__main__':
    try:
        with single_writer():
            run()
    except (OSError, KeyError, TypeError, IndexError, subprocess.SubprocessError):
        sys.exit('Reconciliation stopped. Check Git signatures, transport, admission and rollout.')
    except ValueError as error:
        sys.exit(str(error) if type(error) is ValueError else 'Unexpected data. Reconciliation stopped.')
