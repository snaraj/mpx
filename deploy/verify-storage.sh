#!/usr/bin/env bash
# Render locally. Never install claims, contact a cluster or fetch schemas.
set -euo pipefail
export KUBECONFIG=/dev/null
if (( $# > 1 )); then
  echo "Usage: bash deploy/verify-storage.sh [absolute-local-pvc-schema.json]" >&2
  exit 2
fi
schema=${1-${KUBECONFORM_SCHEMA_FILE:-}}
if [[ -n $schema ]]; then
  # Limit kubeconform to a single standalone file with only internal references.
  if [[ $schema != /*.json || ! -f $schema || ! -r $schema || $schema == *'{{'* ]] ||
      ! jq -e 'type == "object" and
        all(.. | objects | .["$ref"]? | select(. != null); startswith("#"))' "$schema" >/dev/null; then
    echo "Expected a readable absolute standalone PVC schema with local references" >&2
    exit 1
  fi
elif [[ ${MPX_REQUIRE_SCHEMA:-0} == 1 || $# -gt 0 ]]; then
  echo "Missing required local PVC schema file" >&2
  exit 1
else
  echo "SKIP: optional kubeconform check, no local PVC schema supplied" >&2
fi

cd "$(dirname "$0")"
chart=./mpx-storage
media=(--set-string media.storageClassName=archive.test --set-string media.size=2Ti)
catalog=(--set-string catalog.storageClassName=state.test --set-string catalog.size=32Gi)
static_media=(--set-string media.volumeName=existing-media)
static_catalog=(--set-string catalog.volumeName=existing-catalog)
dynamic_media=(--set media.allowDynamicProvisioning=true)
dynamic_catalog=(--set catalog.allowDynamicProvisioning=true)
settings=("${media[@]}" "${catalog[@]}")
static=("${settings[@]}" "${static_media[@]}" "${static_catalog[@]}")
dynamic=("${settings[@]}" "${dynamic_media[@]}" "${dynamic_catalog[@]}")

render() {
  helm template storage-test "$chart" --namespace private-test "$@"
}

verify_pair() {
  local media_volume=$1 catalog_volume=$2 manifest
  shift 2
  helm lint --strict "$chart" "${settings[@]}" "$@"
  manifest=$(render "${settings[@]}" "$@")
  # Exact object equality also rejects extra resources, annotations, selectors,
  # data sources, namespace changes and any PV or StorageClass management.
  printf '%s\n' "$manifest" | yq eval -o=json '.' - |
    jq -se --arg media "$media_volume" --arg catalog "$catalog_volume" '
      def pvc($name; $class; $size; $volume):
        {apiVersion:"v1",kind:"PersistentVolumeClaim",
         metadata:{name:$name,namespace:"private-test",
                   annotations:{"helm.sh/resource-policy":"keep"}},
         spec:({accessModes:["ReadWriteOnce"],volumeMode:"Filesystem",
                storageClassName:$class,resources:{requests:{storage:$size}}}
               + if $volume == "" then {} else {volumeName:$volume} end)};
      sort_by(.metadata.name) == [
        pvc("mpx-catalog";"state.test";"32Gi";$catalog),
        pvc("mpx-media";"archive.test";"2Ti";$media)
      ]' >/dev/null || { echo "Unexpected MPX claim contract" >&2; exit 1; }
  if [[ -n $schema ]]; then
    printf '%s\n' "$manifest" | kubeconform -strict -summary -schema-location "$schema"
  fi
}

verify_pair existing-media existing-catalog "${static_media[@]}" "${static_catalog[@]}"
verify_pair "" "" "${dynamic_media[@]}" "${dynamic_catalog[@]}"
verify_pair existing-media "" "${static_media[@]}" "${dynamic_catalog[@]}"
verify_pair "" existing-catalog "${dynamic_media[@]}" "${static_catalog[@]}"
echo "PASS: static, dynamic and both mixed pairs render exactly two fixed kept claims"

rejections=0
reject() {
  local output
  if output=$(render "$@" 2>&1); then
    echo "Unexpectedly accepted invalid storage case $((rejections + 1))" >&2
    exit 1
  fi
  # Do not count a CLI or Helm environment error as a successful negative test.
  case "$output" in
    *schema*|*"execution error at"*|*"execution error ("*) ;;
    *) echo "Unexpected Helm failure in case $((rejections + 1))" >&2; exit 1 ;;
  esac
  rejections=$((rejections + 1))
}

reject
reject "${settings[@]}"
reject "${settings[@]}" "${dynamic_media[@]}"
reject "${settings[@]}" "${dynamic_catalog[@]}"
reject "${static[@]}" --set-string catalog.volumeName=existing-media
reject "${static[@]}" --set-string media.size=8388608Ti
for claim in media catalog; do
  reject "${static[@]}" --set "$claim.allowDynamicProvisioning=true"
  reject "${static[@]}" --set-string "$claim.allowDynamicProvisioning=false"
  reject "${dynamic[@]}" --set-string "$claim.allowDynamicProvisioning=true"
  reject "${dynamic[@]}" --set-string "$claim.storageClassName="
  reject "${dynamic[@]}" --set-string "$claim.size="
  reject "${static[@]}" --set-string "$claim.volumeName="
  reject "${static[@]}" --set-string "$claim.volumeName=../path"
  reject "${static[@]}" --set-string "$claim.volumeName=PV.invalid"
  for bad in "" local/dir "not a name" .invalid local..name UpperCase -leading trailing-; do
    reject "${static[@]}" --set-string "$claim.storageClassName=$bad"
  done
  for bad in "" 0Gi -1Gi 1.5Gi 01Gi 5G 1234 1gi; do
    reject "${static[@]}" --set-string "$claim.size=$bad"
  done
  for key in name claimName selector accessModes hostPath storageClass annotations dataSource; do
    reject "${static[@]}" --set-string "$claim.$key=unexpected"
  done
done
for key in namespace storageClass pv provisioner hostPath allowDynamicProvisioning; do
  reject "${static[@]}" --set-string "$key=unexpected"
done

# Confirm that the binding guard still applies if Helm supports skipping schemas.
if [[ $(helm template --help) == *--skip-schema-validation* ]]; then
  reject --skip-schema-validation "${settings[@]}"
  reject --skip-schema-validation "${static[@]}" "${dynamic_media[@]}"
  reject --skip-schema-validation "${static[@]}" --set-string catalog.volumeName=existing-media
  reject --skip-schema-validation "${dynamic[@]}" --set-string media.allowDynamicProvisioning=true
  reject --skip-schema-validation "${dynamic[@]}" --set-string catalog.storageClassName=
fi
echo "PASS: $rejections invalid claim configurations rejected"
