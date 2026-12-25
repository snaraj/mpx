"""Measure trusted, optimized Rust catalog tests in separate low-priority processes.

Run explicitly on idle hardware. The output is JSON Lines, one object per
process including raw request latencies. No media files or services required.
"""
import argparse
from collections import defaultdict
import json
import math
import os
from pathlib import Path
import platform
import re
import resource
import shutil
import signal
import statistics
import subprocess
import sys
import tempfile
import time

SIZES = (100000, 150000, 250000, 500000, 1000000)
MIB = 1024 ** 2
TESTS = {"catalog": "scale_tests::full_catalog_100k", "organize": "organize::tests::synthetic_100k"}
SAMPLE = re.compile(r"^bench phase=([a-z0-9_]+) sample=([0-9]+) ms=([0-9.]+)$", re.M)


def percentile(values, quantile):
    return sorted(values)[math.ceil(len(values) * quantile) - 1]


def summarize(raw):
    samples = defaultdict(list)
    for phase, order, value in SAMPLE.findall(raw):
        if int(order) != len(samples[phase]) + 1:
            raise ValueError("missing or duplicate sample")
        value = float(value)
        if not math.isfinite(value) or value < 0:
            raise ValueError("invalid duration")
        samples[phase].append(value)
    if not samples:
        raise ValueError("no phase samples")
    return {name: {
        "count": len(values), "median": statistics.median(values),
        "p95": percentile(values, 0.95) if len(values) >= 20 else None,
        "max": max(values), "values": values
    } for name, values in samples.items()}


def available_mib():
    if sys.platform == "linux":
        match = re.search(r"MemAvailable:\s+(\d+)", Path("/proc/meminfo").read_text())
        return int(match[1]) // 1024 if match else 0
    if sys.platform == "darwin":
        # Exclude active, wired and compressed pages. Do not purge caches.
        vm = subprocess.check_output(["/usr/bin/vm_stat"], text=True)
        size = int(re.search(r"page size of (\d+)", vm)[1])
        return size * sum(int(n) for n in re.findall(
            r"Pages (?:inactive|free|speculative):\s+(\d+)", vm)) // MIB
    raise RuntimeError("requires Darwin or Linux")


REPEATED = {
    "catalog": {"first_browse", "random_page", "warm_prefix", "broad_prefix"},
    "organize": {"warm_search"},
}
SHARED = {"warm_genre", "miss", "filtered_facet", "high_cardinality"}
SINGLE = {
    "catalog": {"setup", "load", "first_shelf", "browse_all", "search_prefix",
                "first_facet", "distinct_titles", "replace", "reload", "facet_after_reload"},
    "organize": {"build", "facet", "search", "distinct_titles", "bulk", "overlay_reload"},
}


def qualify(result):
    """Recheck the OS high-water mark even if polling missed the peak."""
    if result["peak_rss_bytes"] > result["cap_mib"] * MIB:
        return dict(result, status="memory_budget")
    lane = result["lane"]
    phases = result["ms"]
    expected = {k: 31 for k in SHARED | REPEATED[lane]}
    expected.update({k: 1 for k in SINGLE[lane]})
    if (set(phases) != set(expected)
            or any(phases[k]["count"] != n or len(phases[k]["values"]) != n
                   for k, n in expected.items())):
        return dict(result, status="missing_measurement")
    return dict(result, status="ok")


def address_limit(budget, inherited):
    soft, hard = inherited
    cap = min([budget * MIB] + [n for n in (soft, hard) if n != resource.RLIM_INFINITY])
    return cap, hard


def trial(binary, rows, lane, iteration, cap, root):
    budget = min(cap, available_mib() - 1400)
    result = dict(schema=1, platform=sys.platform, arch=platform.machine(),
                  cpu_count=os.cpu_count(), rows=rows, lane=lane, trial=iteration,
                  cap_mib=budget, status="incomplete")
    # A new snapshot can overlap the existing one. Keep disk headroom for cleanup.
    if budget < 768 or shutil.disk_usage(root).free < rows * 4000 + 2 * 1024 * MIB:
        return dict(result, status="insufficient_headroom")
    with tempfile.TemporaryDirectory(dir=root) as temp, tempfile.TemporaryFile(dir=root) as log:
        env = {"MPX_BENCH_ROWS": str(rows), "TMPDIR": temp, "PATH": os.defpath}
        def restrict():
            os.nice(10)
            resource.setrlimit(resource.RLIMIT_CORE, (0, 0))
            if sys.platform == "linux":
                inherited = resource.getrlimit(resource.RLIMIT_AS)
                resource.setrlimit(resource.RLIMIT_AS, address_limit(budget, inherited))
        start = time.monotonic()
        with subprocess.Popen([binary, "--exact", TESTS[lane], "--ignored", "--test-threads=1",
                               "--nocapture"], stdin=subprocess.DEVNULL, stdout=log,
                              stderr=subprocess.STDOUT, env=env, cwd=temp, preexec_fn=restrict) as proc:
            try:
                next_check = start
                while True:
                    pid, status, usage = os.wait4(proc.pid, os.WNOHANG)
                    if pid:
                        proc.returncode = os.waitstatus_to_exitcode(status)
                        break
                    if time.monotonic() - start > 900:
                        proc.send_signal(signal.SIGKILL)
                        result["status"] = "timeout"
                    elif sys.platform == "darwin" and time.monotonic() >= next_check:
                        next_check = time.monotonic() + 0.2
                        rss = subprocess.run(["/bin/ps", "-p", str(proc.pid), "-o", "rss="],
                                             capture_output=True, text=True).stdout.strip()
                        if rss.isdecimal() and int(rss) > budget * 1024:
                            proc.send_signal(signal.SIGKILL)
                            result["status"] = "memory_budget"
                    time.sleep(0.01)
            finally:
                if proc.returncode is None:
                    proc.kill()
        elapsed = time.monotonic() - start
        log.seek(0)
        output = log.read().decode(errors="replace")
    result.update(wall_s=round(elapsed, 4), user_s=usage.ru_utime, system_s=usage.ru_stime,
                  cpu_pct_one_core=round(100*(usage.ru_utime+usage.ru_stime)/elapsed, 2),
                  peak_rss_bytes=usage.ru_maxrss * (1 if sys.platform == "darwin" else 1024),
                  major_faults=usage.ru_majflt, minor_faults=usage.ru_minflt, exit=proc.returncode)
    size_key = "snapshot_bytes" if lane == "catalog" else "overlay_bytes"
    match = re.search(r"scale rows=(\d+) " + size_key + r"=(\d+)", output)
    if match and int(match[1]) == rows:
        result[size_key] = int(match[2])
    if proc.returncode or "1 passed; 0 failed" not in output:
        if result["status"] == "incomplete":
            result["status"] = "allocation_failed" if "memory allocation" in output else "failed"
        return result
    if size_key not in result:
        raise ValueError("dataset size not confirmed")
    return qualify(dict(result, ms=summarize(output)))


def main():
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("binary", type=Path, help="locally compiled rustc --test -O executable")
    cli.add_argument("--rows", type=int, nargs="+", choices=SIZES, default=[100000])
    cli.add_argument("--lanes", choices=TESTS, nargs="+", default=list(TESTS))
    cli.add_argument("--trials", type=int, choices=range(1, 11), default=1)
    cli.add_argument("--cap-mib", type=int, default=4096)
    args = cli.parse_args()
    binary = args.binary.resolve(strict=True)
    for rows in sorted(set(args.rows)):
        for lane in args.lanes:
            for i in range(args.trials):
                result = trial(str(binary), rows, lane, i + 1, args.cap_mib, tempfile.gettempdir())
                print(json.dumps(result, allow_nan=False, separators=(",", ":")), flush=True)
                if result["status"] != "ok":
                    raise SystemExit(1)


if __name__ == "__main__":
    main()
