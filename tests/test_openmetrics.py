"""Validate single-source conversion without exposing raw operator records."""
from copy import deepcopy
from io import BytesIO
import json
from pathlib import Path
import subprocess
import sys
import unittest

from tools import openmetrics as om


def snapshot():
    hist = dict(bins=[1, 2] + [0] * 8 + [1], sum_ns=6_010_000_001)
    return dict(event="mpx.metrics", v=1, start_ms=100, ts_ms=200, seq=1,
                active=2, requests=[3, 1, 0, 0] + [0] * 16, audio_bytes=123456,
                dropped=[1, 0, 2], catalog=deepcopy(hist), read=deepcopy(hist), flush=deepcopy(hist),
                media=dict(seq=3, last_ok=3, last_failure=2, remaining_ms=1100, result="ok", flush="failed"))


def encode(*rows):
    return b"".join(json.dumps(r).encode() + b"\n" for r in rows)


class Metrics(unittest.TestCase):
    def test_exact_sample_count_and_cumulative_histograms(self):
        row = om.latest(BytesIO(encode(snapshot())), now=250)
        result = om.exposition(row)
        self.assertTrue(result.endswith("# EOF\n"))
        self.assertIn("# TYPE mpx_requests counter\n", result)
        self.assertIn('mpx_requests_total{operation="range",outcome="completed"} 3\n', result)
        self.assertIn("mpx_audio_payload_bytes_total 123456\n", result)
        self.assertIn('mpx_diagnostic_events_dropped_total{reason="writer"} 2\n', result)
        self.assertNotIn("last_failure", result)
        self.assertNotIn("remaining_ms", result)
        self.assertNotIn("start_ms", result)
        samples = [line for line in result.splitlines() if not line.startswith("#")]
        self.assertEqual(len(samples), 64)
        self.assertEqual(len({line.rsplit(" ", 1)[0] for line in samples}), len(samples))
        for stage in ("catalog", "read", "flush"):
            stem = "mpx_stage_duration_seconds"
            expected = [1] + [3] * 9 + [4]
            buckets = [s for s in samples if s.startswith(f'{stem}_bucket{{stage="{stage}",')]
            self.assertEqual([int(s.split()[-1]) for s in buckets], expected)
            self.assertTrue(buckets[-1].endswith('le="+Inf"} 4'))
            self.assertIn(f'{stem}_count{{stage="{stage}"}} 4', samples)
            self.assertIn(f'{stem}_sum{{stage="{stage}"}} 6.010000001', samples)
        legacy = om.exposition(row, prometheus=True)
        self.assertIn("# TYPE mpx_requests_total counter\n", legacy)
        self.assertNotIn("# EOF", legacy)
        self.assertNotIn("# UNIT", legacy)
        self.assertEqual([s for s in legacy.splitlines() if not s.startswith("#")], samples)

    def test_lost_intervals_restart_replay_and_expiration(self):
        first = snapshot()
        later = dict(first, seq=3, ts_ms=300, active=0, audio_bytes=234567)
        restart = dict(first, start_ms=310, seq=1, ts_ms=410)
        self.assertEqual(om.latest(BytesIO(encode(first, later)), now=400), later)
        self.assertEqual(om.latest(BytesIO(encode(first, later, restart)), now=420), restart)
        for rows in ((later, first), (first, first), (later, dict(later, seq=4, audio_bytes=0)),
                     (first, dict(later, start_ms=150)), (restart, dict(first, ts_ms=410))):
            with self.assertRaises(ValueError):
                om.latest(BytesIO(encode(*rows)), now=430)
        for t in (199, 150200):
            with self.assertRaises(ValueError):
                om.latest(BytesIO(encode(first)), now=t)
        self.assertEqual(om.latest(BytesIO(encode(first)), now=150199), first)

    def test_refuse_unknown_duplicate_malformed_and_sensitive_data(self):
        row = snapshot()
        raw = encode(row)
        bad = [b"", b"{}", raw[:-1], b"\xff\n", b" " * 4096 + raw,
               b'{"event":"private-marker",' + raw[1:],
               b'{"v":1,' + raw[1:], raw + b"null\n", b"[1]\n"]
        for key, value in (("v", 2), ("v", True), ("ts_ms", -1), ("extra", "private-marker"),
                           ("event", "error"), ("requests", [1] * 21), ("active", 5),
                           ("audio_bytes", 2**64), ("audio_bytes", 1.5), ("dropped", [True, 1, 0]),
                           ("read", dict(row["read"], bins=[0] * 11)), ("flush", None),
                           ("media", dict(row["media"], result="private-marker")),
                           ("media", dict(row["media"], flush="skipped"))):
            bad.append(encode(dict(row, **{key: value})))
        for data in bad:
            with self.assertRaises(ValueError):
                om.latest(BytesIO(data), now=300)
        rows = [dict(row, seq=n) for n in range(1, 66)]
        self.assertEqual(om.latest(BytesIO(encode(*rows[:-1])), now=300)["seq"], 64)
        with self.assertRaises(ValueError):
            om.latest(BytesIO(encode(*rows)), now=300)

    def test_cli_never_repeats_bad_input_or_partial_results(self):
        tool = Path(om.__file__)
        result = subprocess.run([sys.executable, "-IB", tool],
                                input=encode(snapshot()) + b'{"secret":"private-marker"}\n',
                                capture_output=True, timeout=5)
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual(result.stdout, b"")
        self.assertNotIn(b"private-marker", result.stderr)
        self.assertNotIn(b"Traceback", result.stderr)


if __name__ == "__main__":
    unittest.main()
