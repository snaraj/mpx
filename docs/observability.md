# Optional server monitoring

Install MPX and connect a player as usual. Monitoring is off. No collector,
account, exporter, separate service or additional access is required.

For a home server, start with [local server logs](cluster.md#server-logs).
The optional summary helps answer three questions. Did the server receive a
range request? Did it read media? Did it flush a reply? A successful search
can coexist with an unavailable recording. Even a successful flush leaves
client verification, decoding and output unknown.

For the separate [selected listener timing option](listener.md#measure-one-selected-range),
a trusted operator and the client can both opt in to measure server handling
during one successful range. That measurement travels only in the reply.
It does not enable collection or add any metric labels.

## Enable one resident server

This option applies to the native Linux resident server. A standalone player,
`serve`, the scoped listener and the Python reference service keep their own
behavior. The feature adds no port, listener, scraper, sidecar or network
access. Leave the existing deny-all policy in place.

1. Select the approved image and storage using [the chart](cluster.md).
   Omit `observability` to keep the original manifest. To opt in, add this
   values fragment to the reviewed input for either storage mode.

   ```yaml
   observability:
     mode: summary
   ```

2. Check the render offline. For an existing approved library image in
   `IMAGE`, run from the repository root.

   ```sh
   helm template library deploy/mpx --namespace mpx --set-string storage=library --set-string "image=$IMAGE" --set-string observability.mode=summary
   ```

   The only workload difference is a literal `MPX_OBSERVABILITY=summary`
   environment entry in the existing container. The native daemon reads
   this setting once at startup. Do not grant permission to modify arbitrary
   environment variables.

3. For the [signed deployment workflow](ci.md#private-development-delivery-from-git),
   include `"observability": "summary"` in the pin-only commit alongside
   the four required fields. Compute `manifest` from the **enabled** Helm bytes.
   Both the mode and digest must agree. [Flux](flux.md) reproduces the exact
   variant from the reviewed template, adds a mode annotation to its suspended
   controller and checks the corresponding environment during rollout review.
   Keep one writer, pre-stage the verified image and retain the previous
   approved render. A setting change replaces the pod. Drain active work
   before applying it through the existing release procedure.

4. After the approved rollout, allow one 60-second summary interval after
   startup. For a retained library with an authorized log reader, inspect
   the latest records locally.

   ```sh
   kubectl -n mpx logs deployment/library-mpx -c mpx --since=2m | grep -F '"event":"mpx.metrics"'
   ```

5. To turn it off, omit the setting and optional pin field, verify a new
   signed default render and follow the same rollout checks. Disable the
   external mapping and expire its cached data. Existing copies in container
   logs or a monitoring system follow that system's retention policy.

## Read an incident locally

Every changed summary is one JSON line with event `mpx.metrics` and version
`v=1`. A first snapshot establishes a baseline. Further snapshots use the
existing 60-second check, skipping unchanged counters and status. No sampling
request opens a recording. No client setting can turn this feature on.

| Local evidence | Interpretation |
| --- | --- |
| Existing workload probe passes | Directory checks and empty catalog search succeeded. Look separately for demand reads. |
| `media: null` | No current media observation. This also covers expired evidence and an invalidated publication. |
| `result: unavailable` or `changed` | An actual range reached storage and failed. A stale requested digest can be refused before storage, leaving media status unchanged. |
| `result: ok`, `flush: failed` | Storage returned the requested range. The server failed to finish a successful response. |
| `result: ok`, `flush: ok` | A read succeeded and the response was flushed. Validate the bytes at the recipient separately. |

For example, this fragment shows read 8 failing after read 7 succeeded.

```json
{"seq":8,"remaining_ms":120000,"last_ok":7,"last_failure":8,"result":"unavailable","flush":"skipped"}
```

`media.seq` orders observed read completions. Zero in `last_ok` or
`last_failure` means no retained observation of that kind. A slow flush
cannot overwrite a later read. A pending flush is unconfirmed. Only an
actual subsequent read can show recovery for that range. One read cannot
prove that every file is healthy. A successful search never repairs a
failed read. Treat status as unknown after a change in publication, a gap
in evidence or a clock discrepancy. Subtract elapsed transit time from
`remaining_ms` using the record's `ts_ms`. Discard when that reaches zero,
or when transit time is unknown. No observation lasts over 150 seconds.

## Export only the aggregate counters

Use a trusted local copy of the [adapter](../tools/openmetrics.py) and Python
3.12 or later on the operator side. It reads a finite batch of **one
container's** ordered snapshot lines on stdin, and writes OpenMetrics 1.0 to
stdout. No file or endpoint is created. The following Bash example works
from the checkout with the same log access as above.

```bash
set -o pipefail
kubectl -n mpx logs deployment/library-mpx -c mpx --since=2m |
  grep -F '"event":"mpx.metrics"' |
  python3 -IB tools/openmetrics.py
```

Use `--prometheus` for a consumer that requires Prometheus text format
0.0.4, such as an existing textfile collector. An operator-managed collector
should publish only a complete successful conversion, replace its previous
sample atomically, and remove stale output even if its refresh job stops.
An inactive library may have no recent sample. Do not append successive
exports or combine replicas, previous containers or independent processes.

Each batch is limited to 64 lines of at most 4,096 bytes each. The adapter
rejects malformed, extra or duplicate fields, invalid counters, reordered
or repeated records and a newest record older than the 150-second window
or from the future. It emits only the newest complete snapshot. A later
cumulative record can bridge a missing interval in the same process.
`start_ms` distinguishes process generations. A reset requires a later
start and new baseline. The converter has no persistent cursor. The
operator must enforce source identity, freshness and order between batches.
Filter to the selected schema **before** forwarding and disable automatic
resource enrichment. Never forward the full stderr stream. Timestamps,
generation, sequence, media status and individual log records stay local.

### What is measured

| Series | Dimensions and meaning | Count |
| --- | --- | ---: |
| `mpx_requests_total` | `operation` is range, detail, browse, control or other. `outcome` is completed, denied, failed or cancelled. | 20 |
| `mpx_audio_payload_bytes_total` | Raw audio payload length for fully flushed responses, excluding framing and base64 expansion. | 1 |
| `mpx_active_sessions` | Open sessions counted by the existing resident activity log. | 1 |
| `mpx_diagnostic_events_dropped_total` | `reason` is full, contention or writer. Loss can make the observed totals incomplete. | 3 |
| `mpx_stage_duration_seconds` | Histograms for catalog, read and flush. Eleven cumulative buckets including infinity, sum and count per stage. | 39 |

Each terminal attempt is counted once when observed. Successful state polls
and readiness probes are excluded. A request refused before storage is
denied. Storage failures, internal errors and failed writes are failures.
Cancellation identifies a failed write during shutdown. For range requests,
`catalog` covers successful acquisition of the current index. `read`
starts after range and digest checks and includes snapshot validation and
I/O, including failed attempts. `flush` times writing and flushing a frame,
including failed writes, across all counted operations. Do not add stage
percentiles together. No dispatch, reload or client-render timing is inferred.

### Connect an existing monitoring system

Keep access to the aggregate surface private. Use only a collector already
authorized to consume it. These examples use the reserved host
`monitor.example.invalid` for that separate, operator-owned surface.

- **Prometheus and Grafana.** Configure the existing exporter to publish
  the converted OpenMetrics body with the correct media type. An existing
  Prometheus installation can use the following job. Alternatively expose
  the Prometheus text through its existing textfile collector.

  ```yaml
  scrape_configs:
    - job_name: mpx
      scheme: https
      scrape_interval: 60s
      static_configs:
        - targets: ["monitor.example.invalid:443"]
  ```

  In Grafana select that Prometheus source. Plot failed range attempts per
  second, lost diagnostics and read p95 in separate panels. Scope to a single
  selected instance and hide stale or missing samples. Show the observation
  count alongside p95 and hide p95 below 20 completions.

  ```promql
  rate(mpx_requests_total{job="mpx",operation="range",outcome="failed"}[10m])
  ```

  ```promql
  increase(mpx_diagnostic_events_dropped_total{job="mpx"}[10m])
  ```

  ```promql
  histogram_quantile(0.95, rate(mpx_stage_duration_seconds_bucket{job="mpx",stage="read"}[10m]))
    and increase(mpx_stage_duration_seconds_count{job="mpx",stage="read"}[10m]) >= 20
    and mpx_stage_duration_seconds_count{job="mpx",stage="read"}
  ```

  Keep the workload readiness panel tied to the existing probe source.
  For the latest media status use the local log only. A rise in catalog
  time can motivate a review of recent publications. It cannot identify
  which operation caused the wait.

- **OpenTelemetry.** An existing [Collector Prometheus receiver](https://opentelemetry.io/docs/platforms/kubernetes/collector/components/#prometheus-receiver)
  can reuse the same `scrape_configs` under `receivers.prometheus/mpx.config`.
  Reference that receiver once in the existing metrics pipeline. Keep
  batching, retries, queue limits, resource filtering and any OTLP export
  outside MPX. Parsing a JSON log as a log record alone does not produce
  histogram metrics. There is no always-on trace exporter.

- **Datadog.** If an operator already uses the
  [Agent OpenMetrics integration](https://docs.datadoghq.com/integrations/openmetrics/),
  match the metric families explicitly. Agent 7.32 and later match counter
  names without the `_total` suffix. This example is for configuration
  review only. Provider ingestion can incur custom metric charges.

  ```yaml
  instances:
    - openmetrics_endpoint: https://monitor.example.invalid/metrics
      namespace: mpx
      metrics:
        - mpx_requests
        - mpx_audio_payload_bytes
        - mpx_active_sessions
        - mpx_diagnostic_events_dropped
        - mpx_stage_duration_seconds
  ```

## Privacy and failure behavior

The resident observer uses fixed counters and buckets. It emits at most
one additional 4 KiB line per 60-second check. Sustained maximum raw
output is 5.625 MiB per day before log framing, rotation and forwarding.
An isolated writer uses an eight-line queue with at most one pending
summary and one write in flight. A blocked sink can strand that writer.
Requests use nonblocking submission. No request or shutdown waits for
the writer. Failure to start the observer leaves the existing local logs
in place. Queue overflow, contention and failed writes lose evidence.
The final report or shutdown line can be lost. There is no disk spool or
retry loop. Treat missing records as missing evidence.

Read activity can still reveal when someone listened. Restrict access,
choose short retention and account for collector storage and network
traffic separately. Keep diagnostic exports, library history and operator
access independent. Never add track, listener, infrastructure or grant
identifiers to labels. If panels stop updating, inspect local records,
mode, process start, clock skew and losses before investigating playback.
An absent collector has no control path back into the server.
