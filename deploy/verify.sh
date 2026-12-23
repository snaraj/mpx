#!/usr/bin/env bash
# Offline only. Never use kubeconform's default remote schema location.
set -euo pipefail
cd "$(dirname "$0")"
digest=$(printf 'ab%.0s' {1..32})
image="localhost/mpx@sha256:$digest"
render() {
  helm template trial ./mpx --namespace private-test "$@"
}

helm lint --strict ./mpx --set-string "image=$image"
manifest=$(render --set-string "image=$image")
render --set-string "image=registry.local:5000/music/mpx@sha256:$digest" >/dev/null
printf '%s\n' "$manifest" | yq eval -o=json '.' - | jq -se --arg image "$image" '
  (map(.kind) | sort) == ["Deployment","NetworkPolicy"] and
  all(.[]; .metadata.namespace == "private-test" and .metadata.name == "trial-mpx") and
  (INDEX(.kind) as $obj |
    $obj.Deployment.spec as $d |
    $d.template.spec as $pod |
    $pod.containers[0] as $c |
    $obj.NetworkPolicy.spec as $policy |
    ["/usr/bin/python3","-m","mpx.runtime"] as $cmd |
    $obj.Deployment.apiVersion == "apps/v1" and
    $obj.NetworkPolicy.apiVersion == "networking.k8s.io/v1" and
    $d.replicas == 1 and $d.strategy == {"type":"Recreate"} and
    $d.selector == {"matchLabels":$d.template.metadata.labels} and
    $d.selector.matchLabels["app.kubernetes.io/instance"] == "trial" and
    $policy == {podSelector:$d.selector,policyTypes:["Ingress","Egress"],ingress:[],egress:[]} and
    $pod.automountServiceAccountToken == false and $pod.enableServiceLinks == false and
    ([$pod.hostNetwork,$pod.hostPID,$pod.hostIPC,$pod.initContainers] | any | not) and
    $pod.securityContext == {runAsNonRoot:true,runAsUser:65532,runAsGroup:65532,
      fsGroup:65532,seccompProfile:{type:"RuntimeDefault"}} and
    ($pod.containers | length) == 1 and
    $c.image == $image and $c.imagePullPolicy == "Never" and
    $c.workingDir == "/app" and $c.command == $cmd and
    ($c | has("envFrom") or has("lifecycle") or has("startupProbe") or has("livenessProbe") | not) and
    ($pod | has("imagePullSecrets") or has("serviceAccountName") or has("ephemeralContainers") | not) and
    $c.env == [{name:"PYTHONDONTWRITEBYTECODE",value:"1"},{name:"PYTHONUNBUFFERED",value:"1"},
      {name:"TMPDIR",value:"/tmp"},{name:"HOME",value:"/tmp"}] and
    $c.readinessProbe.exec.command == ($cmd + ["check"]) and
    ([$c.ports,$c.args,$c.stdin,$c.tty] | any | not) and
    $c.securityContext == {allowPrivilegeEscalation:false,readOnlyRootFilesystem:true,
      capabilities:{drop:["ALL"]}} and
    ([$c.resources.requests,$c.resources.limits] |
      all(.[]; (keys == ["cpu","ephemeral-storage","memory"]) and all(.[]; test("^[1-9]")))) and
    $c.volumeMounts == [{name:"state",mountPath:"/var/lib/mpx"},{name:"tmp",mountPath:"/tmp"}] and
    $pod.volumes == [{name:"state",emptyDir:{sizeLimit:"512Mi"}},{name:"tmp",emptyDir:{sizeLimit:"64Mi"}}]
  )
' >/dev/null || { echo "Rendered MPX isolation or lifecycle check failed" >&2; exit 1; }
echo "PASS: pinned images, lifecycle, isolation and resource bounds"

reject() {
  local result
  if result=$(render "$@" 2>&1); then
    echo "Unexpectedly accepted: $*" >&2
    exit 1
  fi
  [[ $result == *schema* ]] || { echo "$result" >&2; exit 1; }
}
reject
for bad in "" "localhost/mpx" "localhost/mpx:latest" "mpx@sha256:$digest" \
    "local/mpx@sha256:$digest" "localhost/mpx:tag@sha256:$digest" \
    "localhost/mpx@sha256:abc" "${image}0" "localhost/mpx@sha256:${digest%?}z" \
    "localhost/mpx@sha512:$digest" "localhost:12:34/mpx@sha256:$digest"; do
  reject --set-string "image=$bad"
done
for key in service.enabled imagePullPolicy replicas hostPath; do
  reject --set-string "image=$image" --set-string "$key=unexpected"
done
echo "PASS: missing, unpinned and malformed images and unsupported overrides rejected"

if [[ -n ${KUBECONFORM_SCHEMA_DIR:-} ]]; then
  schemas=$(cd "$KUBECONFORM_SCHEMA_DIR" && pwd -P)
  { cat namespace.yaml; printf '\n---\n%s\n' "$manifest"; } | kubeconform -strict -summary \
    -schema-location "$schemas/{{.ResourceKind}}{{.KindSuffix}}.json"
elif [[ ${MPX_REQUIRE_SCHEMA:-0} == 1 ]]; then
  echo "Missing required schema directory" >&2
  exit 1
else
  echo "SKIP: set KUBECONFORM_SCHEMA_DIR to a local standalone-strict schema directory" >&2
fi
