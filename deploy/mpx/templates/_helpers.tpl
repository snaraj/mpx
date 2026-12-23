{{- define "mpx.selector" -}}
app.kubernetes.io/name: mpx
app.kubernetes.io/instance: {{ .Release.Name | quote }}
{{- end -}}
