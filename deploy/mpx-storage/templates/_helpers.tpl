{{/* Enforce binding choices even when a caller disables schema validation. */}}
{{- define "mpx-storage.validate" -}}
{{- if ne (keys .Values | sortAlpha | join ",") "catalog,media" -}}
  {{- fail "mpx-storage accepts only catalog and media" -}}
{{- end -}}
{{- $dns := `^[a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?(\.[a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?)*$` -}}
{{- $unitBytes := dict "Mi" 1048576 "Gi" 1073741824 "Ti" 1099511627776 -}}
{{- range $name, $claim := .Values -}}
  {{- if or (not (kindIs "map" $claim)) (ne (keys $claim | sortAlpha | join ",") "allowDynamicProvisioning,size,storageClassName,volumeName") -}}
    {{- fail (printf "%s requires exactly the documented claim fields" $name) -}}
  {{- end -}}
  {{- if or (not (kindIs "string" $claim.storageClassName)) (gt (len $claim.storageClassName) 253) (not (regexMatch $dns $claim.storageClassName)) -}}
    {{- fail (printf "%s requires an explicit storageClassName" $name) -}}
  {{- end -}}
  {{- if or (not (kindIs "string" $claim.size)) (not (regexMatch "^[1-9][0-9]{0,12}(Mi|Gi|Ti)$" $claim.size)) -}}
    {{- fail (printf "%s requires a positive whole Mi, Gi or Ti size" $name) -}}
  {{- end -}}
  {{- $unit := regexFind "[MGT]i$" $claim.size -}}
  {{- if gt (int64 (trimSuffix $unit $claim.size)) (div 9223372036854775807 (index $unitBytes $unit)) -}}
    {{- fail (printf "%s size exceeds the supported byte count" $name) -}}
  {{- end -}}
  {{- if or (not (kindIs "bool" $claim.allowDynamicProvisioning)) (not (kindIs "string" $claim.volumeName)) -}}
    {{- fail (printf "%s requires a boolean provisioning choice and a string volumeName" $name) -}}
  {{- end -}}
  {{- if $claim.allowDynamicProvisioning -}}
    {{- if ne $claim.volumeName "" -}}
      {{- fail (printf "%s cannot combine dynamic provisioning with volumeName" $name) -}}
    {{- end -}}
  {{- else if or (gt (len $claim.volumeName) 253) (not (regexMatch $dns $claim.volumeName)) -}}
    {{- fail (printf "%s requires an existing volumeName unless dynamic provisioning is explicitly enabled" $name) -}}
  {{- end -}}
{{- end -}}
{{- if and .Values.media.volumeName (eq .Values.media.volumeName .Values.catalog.volumeName) -}}
  {{- fail "media and catalog must use distinct existing volumes" -}}
{{- end -}}
{{- end -}}
