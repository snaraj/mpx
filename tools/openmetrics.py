"""Convert up to 64 ordered MPX resident snapshots from one source, offline."""

import argparse
import json
import sys
import time

LIMIT = 4096
FRESH_MS = 150_000
OPS = ("range", "detail", "browse", "control", "other")
OUTCOMES = ("completed", "denied", "failed", "cancelled")
LOSS = ("full", "contention", "writer")
STAGES = ("catalog", "read", "flush")
BOUNDS = ("0.001", "0.005", "0.01", "0.025", "0.05", "0.1", "0.25", "0.5", "1.0", "5.0", "+Inf")


def require(ok):
    if not ok:
        raise ValueError("Invalid, incomplete or stale MPX input")


def unique(pairs):
    fields = dict(pairs)
    require(len(fields) == len(pairs))
    return fields


def exact(obj, keys):
    require(type(obj) is dict and set(obj) == set(keys.split()))


def number(value):
    require(type(value) is int and 0 <= value < 2**64)
    return value


def series(values, length):
    require(type(values) is list and len(values) == length)
    return [number(v) for v in values]


def validate(row):
    exact(row, "event v start_ms ts_ms seq active requests audio_bytes dropped catalog read flush media")
    require(row["event"] == "mpx.metrics" and number(row["v"]) == 1)
    require(0 < number(row["start_ms"]) <= number(row["ts_ms"]) and number(row["seq"]) > 0)
    require(number(row["active"]) <= 4)
    counters = [number(row["audio_bytes"])]
    counters += series(row["requests"], len(OPS) * len(OUTCOMES))
    counters += series(row["dropped"], len(LOSS))
    for stage in STAGES:
        hist = row[stage]
        exact(hist, "bins sum_ns")
        counts = series(hist["bins"], len(BOUNDS))
        total = number(hist["sum_ns"])
        require(sum(counts) or not total)
        counters += counts + [total]
    # Local read status is never included in the remote projection.
    status = row["media"]
    if status is not None:
        exact(status, "seq remaining_ms last_ok last_failure result flush")
        seq = number(status["seq"])
        ok = number(status["last_ok"])
        failed = number(status["last_failure"])
        require(seq > 0 and 0 < number(status["remaining_ms"]) <= FRESH_MS)
        if status["result"] == "ok":
            require(ok == seq > failed and status["flush"] in ("ok", "pending", "failed"))
        else:
            require(status["result"] in ("changed", "unavailable")
                    and failed == seq > ok and status["flush"] == "skipped")
    return counters


def latest(stream, now=None):
    previous = None
    previous_counts = None
    for _ in range(64):
        line = stream.readline(LIMIT + 1)
        if not line:
            break
        require(len(line) <= LIMIT and line.endswith(b"\n"))
        row = json.loads(line.decode("utf-8"), object_pairs_hook=unique)
        counts = validate(row)
        if previous is not None:
            require(row["ts_ms"] >= previous["ts_ms"])
            if row["start_ms"] == previous["start_ms"]:
                require(row["seq"] > previous["seq"] and all(
                    a >= b for a, b in zip(counts, previous_counts, strict=True)))
            else:
                require(row["start_ms"] > previous["ts_ms"])
        previous, previous_counts = row, counts
    else:
        require(not stream.read(1))
    if now is None:
        now = time.time_ns() // 1_000_000
    require(previous is not None and 0 <= now - previous["ts_ms"] < FRESH_MS)
    return previous


def exposition(row, prometheus=False):
    validate(row)
    lines = []

    def family(name, kind, help_text, unit=None):
        if prometheus and kind == "counter":
            name += "_total"
        lines.extend((f"# HELP {name} {help_text}", f"# TYPE {name} {kind}"))
        if unit and not prometheus:
            lines.append(f"# UNIT {name} {unit}")

    family("mpx_requests", "counter", "Resident attempts by terminal outcome.")
    for i, op in enumerate(OPS):
        for j, outcome in enumerate(OUTCOMES):
            count = row["requests"][i * len(OUTCOMES) + j]
            lines.append(f'mpx_requests_total{{operation="{op}",outcome="{outcome}"}} {count}')

    family("mpx_audio_payload_bytes", "counter", "Audio bytes in fully flushed responses.", "bytes")
    lines.append(f'mpx_audio_payload_bytes_total {row["audio_bytes"]}')
    family("mpx_active_sessions", "gauge", "Counted resident sessions still open.")
    lines.append(f'mpx_active_sessions {row["active"]}')
    family("mpx_diagnostic_events_dropped", "counter", "Dropped diagnostic observations and log records.")
    for reason, count in zip(LOSS, row["dropped"], strict=True):
        lines.append(f'mpx_diagnostic_events_dropped_total{{reason="{reason}"}} {count}')

    name = "mpx_stage_duration_seconds"
    family(name, "histogram", "Observed resident stage duration in seconds.", "seconds")
    for stage in STAGES:
        hist = row[stage]
        count = 0
        for bound, value in zip(BOUNDS, hist["bins"], strict=True):
            count += value
            lines.append(f'{name}_bucket{{stage="{stage}",le="{bound}"}} {count}')
        seconds, tail = divmod(hist["sum_ns"], 1_000_000_000)
        lines.append(f'{name}_count{{stage="{stage}"}} {count}')
        lines.append(f'{name}_sum{{stage="{stage}"}} {seconds}.{tail:09d}')
    if not prometheus:
        lines.append("# EOF")
    return "\n".join(lines) + "\n"


def main():
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    parser.add_argument("--prometheus", action="store_true", help="write Prometheus text format 0.0.4")
    args = parser.parse_args()
    try:
        result = latest(sys.stdin.buffer)
        sys.stdout.write(exposition(result, args.prometheus))
    except (ValueError, RecursionError, OSError):
        sys.exit("No complete, recent MPX snapshot available")


if __name__ == "__main__":
    main()
