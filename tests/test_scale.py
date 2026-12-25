"""The reporting gate must not turn incomplete observations into a pass."""
import unittest
from tools import scale


class Benchmark(unittest.TestCase):
    def result(self, lane):
        phases = {k: {"count": 1, "values": [1.0]} for k in scale.SINGLE[lane]}
        phases.update({k: {"count": 31, "values": [2.0]*31}
                       for k in scale.SHARED | scale.REPEATED[lane]})
        return dict(lane=lane, ms=phases, peak_rss_bytes=scale.MIB, cap_mib=1)

    def test_inherited_limits(self):
        infinity = scale.resource.RLIM_INFINITY
        gib = scale.MIB * 1024
        for soft, hard, cap in [(gib, 5*gib, gib), (gib, infinity, gib),
                                (infinity, infinity, 4*gib), (2*gib, 2*gib, 2*gib)]:
            self.assertEqual(scale.address_limit(4096, (soft, hard)), (cap, hard))

    def test_high_water(self):
        report = self.result("organize")
        self.assertEqual(scale.qualify(report)["status"], "ok")
        report["peak_rss_bytes"] += 1
        self.assertEqual(scale.qualify(report)["status"], "memory_budget")

    def test_every_phase_required(self):
        for lane in scale.TESTS:
            report = self.result(lane)
            self.assertEqual(scale.qualify(report)["status"], "ok")
            for phase in list(report["ms"]):
                item = report["ms"].pop(phase)
                self.assertEqual(scale.qualify(report)["status"], "missing_measurement")
                report["ms"][phase] = item
            report["ms"]["miss"]["values"].pop()
            self.assertEqual(scale.qualify(report)["status"], "missing_measurement")

    def test_rank(self):
        lines = [f"bench phase=miss sample={n} ms={n}.0" for n in range(1, 32)]
        raw = "\n".join(lines)
        summary = scale.summarize(raw)["miss"]
        self.assertEqual((summary["median"], summary["p95"], summary["max"]), (16, 30, 31))
        with self.assertRaises(ValueError):
            scale.summarize(raw + "\n" + lines[-1])
