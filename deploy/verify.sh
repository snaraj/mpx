#!/usr/bin/env bash
# Offline only. Never use kubeconform's default remote schema location.
set -euo pipefail
export KUBECONFIG=/dev/null
cd "$(dirname "$0")"
digest=$(printf 'ab%.0s' {1..32})
image="localhost/mpx@sha256:$digest"
version=$(yq '.appVersion' mpx/Chart.yaml)
helm template library ./mpx --namespace mpx --set-string storage=library --set-string "image=$image" |
  cmp - <(sed "s|@IMAGE@|$image|g" flux/library.yaml.in)
# Independently reproduce the optional signed library variant.
helm template library ./mpx --namespace mpx --set-string storage=library --set-string "image=$image" \
  --set-string observability.mode=summary | python3 -IB -c '
import runpy, sys
flux = runpy.run_path("../tools/flux_plan.py")
raw = sys.stdin.buffer.read()
pin = dict(observability="summary", image=sys.argv[1], manifest=flux["sha"](raw))
if flux["workload"](pin) != raw:
    raise SystemExit("Summary render drift")
' "$image"

render() {
  helm template trial ./mpx --namespace private-test "$@"
}

reject() {
  local result
  if result=$(render "$@" 2>&1); then
    echo "Unexpectedly accepted: $*" >&2
    exit 1
  fi
  [[ $result == *schema* ]] || { echo "$result" >&2; exit 1; }
}

verify_mode() {
  local mode=$1 summary=$2 manifest bad key explicit
  shift 2
  helm lint --strict ./mpx --set-string "image=$image" "$@"
  manifest=$(render --set-string "image=$image" "$@")
  if [[ $mode == disposable ]]; then
    explicit=$(render --set-string "image=$image" --set-string storage=disposable "$@")
    [[ $manifest == "$explicit" ]] || { echo "Unexpected storage default" >&2; exit 1; }
  fi
  render --set-string "image=registry.local:5000/music/mpx@sha256:$digest" "$@" >/dev/null

  printf '%s\n' "$manifest" | yq eval -o=json '.' - | jq -se --arg version "$version" --arg image "$image" --arg mode "$mode" --argjson summary "$summary" '
    ($mode == "library") as $library |
    {"app.kubernetes.io/name":"mpx","app.kubernetes.io/instance":"trial"} as $labels |
    {"mpx.local/version": $version} as $annotations |
    {matchLabels:$labels} as $selector |
    ["/app/mpx"] as $cmd |
    [{name:"state",mountPath:"/var/lib/mpx"},
     (if $library then {name:"media",mountPath:"/var/lib/mpx/media",readOnly:true} else empty end),
     {name:"tmp",mountPath:"/tmp"}] as $mounts |
    [(if $library then
        {name:"state",persistentVolumeClaim:{claimName:"mpx-catalog"}},
        {name:"media",persistentVolumeClaim:{claimName:"mpx-media",readOnly:true}}
      else
        {name:"state",emptyDir:{sizeLimit:"512Mi"}}
      end),
     {name:"tmp",emptyDir:{sizeLimit:"64Mi"}}] as $volumes |
    {runAsNonRoot:true,runAsUser:65532,runAsGroup:65532,fsGroup:65532,
     seccompProfile:{type:"RuntimeDefault"}} as $security |
    INDEX(.kind) as $obj |
    $obj.Deployment.spec as $d |
    $d.template.spec as $pod |
    ($pod.containers[0]) as $c |
    (map(.kind) | sort) == ["Deployment","NetworkPolicy"] and
    all(.[]; .metadata == ({namespace:"private-test",name:"trial-mpx",labels:$labels} +
        (if .kind=="Deployment" then {annotations:$annotations} else {} end))
        and keys == ["apiVersion","kind","metadata","spec"]) and
    $obj.Deployment.apiVersion == "apps/v1" and
    $obj.NetworkPolicy.apiVersion == "networking.k8s.io/v1" and
    $obj.NetworkPolicy.spec == {podSelector:$selector,policyTypes:["Ingress","Egress"],
                                ingress:[],egress:[]} and
    $d == {replicas:1,revisionHistoryLimit:2,strategy:{type:"Recreate"},selector:$selector,
           template:{metadata:{labels:$labels,annotations:$annotations},spec:$pod}} and
    $pod == {
      automountServiceAccountToken:false,enableServiceLinks:false,
      securityContext:($security + (if $library then {fsGroupChangePolicy:"OnRootMismatch"} else {} end)),
      containers:[$c],volumes:$volumes
    } and
    $c == {
      name:"mpx",image:$image,imagePullPolicy:"Never",workingDir:"/app",command:$cmd,
      env:[{name:"TMPDIR",value:"/tmp"},{name:"HOME",value:"/tmp"},(if $library then empty else {name:"MPX_DISPOSABLE",value:"1"} end),
           (if $summary then {name:"MPX_OBSERVABILITY",value:"summary"} else empty end)],
      readinessProbe:{exec:{command:($cmd + ["health"])},periodSeconds:15,timeoutSeconds:5,failureThreshold:3},
      securityContext:{allowPrivilegeEscalation:false,readOnlyRootFilesystem:true,capabilities:{drop:["ALL"]}},
      resources:{requests:{cpu:"50m",memory:"64Mi","ephemeral-storage":"64Mi"},
                 limits:{cpu:"500m",memory:"256Mi","ephemeral-storage":"768Mi"}},
      volumeMounts:$mounts
    }
  ' >/dev/null || { echo "Rendered MPX $mode contract failed" >&2; exit 1; }
  echo "PASS: $mode storage, summary=$summary, pinned image, lifecycle, isolation and resource bounds"

  reject "$@"
  for bad in "" "localhost/mpx" "localhost/mpx:latest" "mpx@sha256:$digest" \
      "local/mpx@sha256:$digest" "localhost/mpx:tag@sha256:$digest" \
      "localhost/mpx@sha256:abc" "${image}0" "localhost/mpx@sha256:${digest%?}z" \
      "localhost/mpx@sha256:${digest%?}A" "localhost/mpx@sha512:$digest" \
      "localhost:12:34/mpx@sha256:$digest"; do
    reject "$@" --set-string "image=$bad"
  done
  for key in service.enabled imagePullPolicy replicas hostPath claimName mediaClaim catalogClaim \
      volumes volumeMounts media.readOnly securityContext.fsGroup command args env workingDir \
      readinessProbe.exec.command initContainers; do
    reject "$@" --set-string "image=$image" --set-string "$key=unexpected"
  done
  echo "PASS: $mode rejects invalid images, arbitrary claims and unsupported overrides"

  if [[ -n ${KUBECONFORM_SCHEMA_DIR:-} ]]; then
    local schemas
    schemas=$(cd "$KUBECONFORM_SCHEMA_DIR" && pwd -P)
    { cat namespace.yaml; printf '\n---\n%s\n' "$manifest"; } | kubeconform -strict -summary \
      -schema-location "$schemas/{{.ResourceKind}}{{.KindSuffix}}.json"
  elif [[ ${MPX_REQUIRE_SCHEMA:-0} == 1 ]]; then
    echo "Missing required schema directory" >&2
    exit 1
  else
    echo "SKIP: $mode kubeconform requires KUBECONFORM_SCHEMA_DIR with local standalone-strict schemas" >&2
  fi
}

verify_mode disposable false
verify_mode library false --set-string storage=library
verify_mode disposable true --set-string observability.mode=summary
verify_mode library true --set-string storage=library --set-string observability.mode=summary
for bad in "" off debug true trace; do
  reject --set-string "image=$image" --set-string "observability.mode=$bad"
done
reject --set-string "image=$image" --set-string observability.mode=summary --set-string observability.url=local
reject --set-string "image=$image" --set observability.mode=true
for bad in "" Library LIBRARY persistent trial mpx-media; do
  reject --set-string "image=$image" --set-string "storage=$bad"
done
reject --set-string "image=$image" --set storage=null
reject --set-string "image=$image" --set storage=true
reject --set-string "image=$image" --set-string storage.claimName=other
echo "PASS: only disposable and library storage are allowed"
