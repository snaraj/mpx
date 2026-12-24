"""Operator-run private development reconciliation. Only signed local Git objects."""
import argparse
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
NAME = 'library-mpx'
MANAGER = 'mpx-development'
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


def read_pin(raw):
    pin = json.loads(raw)
    require(isinstance(pin, dict) and set(pin) == {'source', 'image', 'manifest', 'archive'}, 'Missing deployment pin')
    for key, pattern in [('source', '[a-f0-9]{40}'), ('image', 'localhost/mpx@sha256:[a-f0-9]{64}'),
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


def render(pin):
    raw = execute('helm', 'template', 'library', 'deploy/mpx', '--namespace', 'mpx',
                  '--set-string', 'storage=library', '--set-string', 'image='+pin['image'])
    require(hashlib.sha256(raw).hexdigest() == pin['manifest'], 'Chart render differs from Git pin')
    items = [json.loads(line) for line in execute('yq', 'ea', '-o=json', '-I=0', '.', '-', data=raw).splitlines()]
    require([x['kind'] for x in items] == list(KINDS), 'Unexpected rendered resource set')
    for item in items:
        meta = item['metadata']
        require(item['apiVersion'] == KINDS[item['kind']] and meta['name'] == NAME
                and meta['namespace'] == 'mpx' and meta['labels'] == LABELS, 'Unexpected target')
    require(items[1]['spec']['template']['spec']['containers'][0]['image'] == pin['image'],
            'Unexpected deployment image')
    return items


def matches(expected, actual):
    if isinstance(expected, dict):
        return isinstance(actual, dict) and all(k in actual and matches(v, actual[k]) for k, v in expected.items())
    if isinstance(expected, list):
        return isinstance(actual, list) and len(expected) == len(actual) and all(
            matches(a, b) for a, b in zip(expected, actual))
    return type(expected) is type(actual) and expected == actual


def verify(item, live):
    require(live['metadata']['namespace'] == 'mpx' and live['metadata']['name'] == NAME
            and live['kind'] == item['kind'], 'Object identity changed')
    actual = live['spec']
    if item['kind'] == 'NetworkPolicy':
        actual = dict(actual, ingress=actual.get('ingress', []), egress=actual.get('egress', []))
        require(actual == item['spec'], 'Network isolation drift')
        return
    require(matches(item['spec'], actual), 'Deployment drift')
    pod = actual['template']['spec']
    container = pod['containers'][0]
    require(not any(pod.get(k) for k in ('initContainers', 'ephemeralContainers', 'hostNetwork',
            'hostPID', 'hostIPC', 'imagePullSecrets', 'shareProcessNamespace', 'hostAliases'))
            and pod.get('serviceAccountName', 'default') == 'default'
            and not any(container.get(k) for k in ('args', 'lifecycle', 'ports', 'envFrom', 'stdin', 'tty'))
            and not container['securityContext'].get('privileged')
            and not container['securityContext']['capabilities'].get('add')
            and actual['template']['metadata']['labels'] == LABELS, 'Unexpected workload authority')


def preflight(request):
    ns = request('get namespace mpx')
    require(ns['metadata']['labels'].get('pod-security.kubernetes.io/enforce') == 'restricted'
            and ns['status']['phase'] == 'Active', 'Restricted namespace required')
    for volume, access in [('mpx-media', 'ReadOnlyMany'), ('mpx-catalog', 'ReadWriteOnce')]:
        claim = request('get pvc '+volume)
        pv = request('get pv '+volume)
        binding = pv['spec']['claimRef']
        require(claim['status']['phase'] == pv['status']['phase'] == 'Bound'
                and claim['spec']['volumeName'] == volume
                and pv['spec']['persistentVolumeReclaimPolicy'] == 'Retain'
                and 'local' in pv['spec'] and 'nodeAffinity' in pv['spec']
                and binding['name'] == volume and binding['namespace'] == 'mpx'
                and binding['uid'] == claim['metadata']['uid']
                and pv['spec']['accessModes'] == claim['spec']['accessModes'] == [access],
                'Unexpected storage binding')
    require(not request('get services')['items'] and not request('get rolebindings')['items'],
            'Unexpected service or namespace grant')


def reconcile(items, request, apply):
    preflight(request)
    plan = []
    for item in items:
        kind = item['kind']
        target = 'get '+kind.lower()+' '+NAME
        old = request(target+' --ignore-not-found --show-managed-fields')
        if old:
            managers = {m['manager'] for m in old['metadata'].get('managedFields', [])}
            require(MANAGER in managers and not old['metadata'].get('ownerReferences')
                    and old['metadata']['labels'] == LABELS
                    and not any('flux' in m or 'helm' in m or 'kustomize' in m for m in managers),
                    'Will not adopt an existing resource')
            if kind == 'NetworkPolicy':
                verify(item, old)
        cmd = 'apply --server-side --field-manager='+MANAGER+' -f -'
        verify(item, request(cmd+' --dry-run=server', item))
        plan.append((target, cmd, item))
    print('Admission passed for the policy and deployment', flush=True)
    if not apply:
        return
    for target, cmd, item in plan:
        verify(item, request(cmd, item))
        verify(item, request(target))
        print(item['kind'], 'converged', flush=True)


def promote(transport, pin):
    # Only lowercase hex inputs validated above reach the remote shell.
    source = pin['source']
    checksum = hashlib.sha256(execute('git', 'archive', '--format=tar', source)).hexdigest()
    command = """
set -eu
cd "$HOME/.local/share/mpx/builds"
for stage in "$1".????????; do
  test -d "$stage" && test ! -L "$stage" || continue
  (
    cd "$stage"
    test -f image.tar && test ! -L image.tar &&
    echo "$2  source.tar" | sha256sum --check --status &&
    echo "$3  image.tar" | sha256sum --check --status
  ) || continue
  cd "$stage"
  ref="$4"
  digest=${ref#*@}
  tag="localhost/mpx:$1"
  present() {
    sudo -n ctr -n "$1" images ls | awk -v tag="$2" -v d="$digest" '$1==tag && $3==d {found=1}END{exit !found}'
  }
  present mpx-dev "$ref" || exit 1
  sudo -n ctr -n k8s.io images import --digests --local image.tar >/dev/null 2>&1
  present k8s.io "$tag" || exit 1
  if ! present k8s.io "$ref"; then
    sudo -n ctr -n k8s.io images tag "$tag" "$ref"
  fi
  present k8s.io "$ref" || exit 1
  sudo -n crictl inspecti "$ref" | jq -e --arg ref "$ref" '.status.repoDigests | index($ref) != null' >/dev/null
  exit $?
done
exit 1
"""
    execute(transport, 'run', f"/bin/sh -s -- {source} {checksum} {pin['archive']} {pin['image']}",
            data=command.encode(), timeout=150)
    print('Pinned ARM64 image verified in the node image store', flush=True)


def run():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--apply', action='store_true', help='apply after admission checks')
    parser.add_argument('--watch', action='store_true', help='repeat until stopped or first failure')
    parser.add_argument('--promote', action='store_true', help='import verified local image before rollout')
    args = parser.parse_args()
    require(not args.promote or (args.apply and not args.watch), 'Use --promote with one rollout')
    require(not args.watch or args.apply, 'Watch requires --apply')
    transport = os.environ['MPX_TRANSPORT']
    require(Path(transport).is_absolute() and os.access(transport, os.X_OK), 'Private transport required')

    def request(cmd, obj=None):
        body = json.dumps(obj).encode() if obj else b''
        raw = execute(transport, 'run', 'kubectl -n mpx '+cmd+' -o json', data=body)
        return json.loads(raw) if raw.strip() else None

    while True:
        pin = verify_git(os.environ['MPX_HEAD'], os.environ['MPX_SIGNERS'])
        items = render(pin)
        if args.promote:
            reconcile(items, request, False)
            promote(transport, pin)
        reconcile(items, request, args.apply)
        if args.apply:
            execute(transport, 'run', 'kubectl -n mpx rollout status deployment/'+NAME+' --timeout=180s',
                    timeout=200)
            execute(transport, 'run', 'kubectl -n mpx exec deployment/'+NAME+
                    ' -c mpx -- /usr/bin/python3 -m mpx.runtime health')
            print('Running server passed health check', flush=True)
        if not args.watch:
            break
        time.sleep(120)


if __name__ == '__main__':
    try:
        run()
    except (OSError, KeyError, TypeError, IndexError, subprocess.SubprocessError):
        sys.exit('Reconciliation stopped. Check Git signatures, transport, admission and rollout.')
    except ValueError as error:
        sys.exit(str(error) if type(error) is ValueError else 'Unexpected data. Reconciliation stopped.')
