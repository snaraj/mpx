"""Observe a trusted local make delivery or make verify. Never publish a status."""
import argparse
import fcntl
import json
import os
import re
import resource
import stat
import subprocess
import sys
import time


DELIVERY = ("signatures history local snapshot scan compile native parallel archive "
            "transport validation arm_test_build arm_tests arm_player_build reference image smoke recheck").split()
CLIENT = "source contract profiles_and_lanes manifests final".split()
AFTER = {b"PASS mpx/source": "contract", b"PASS mpx/contract": "profiles_and_lanes",
         b"PASS mpx/arm64": "manifests", b"PASS mpx/manifests": "final"}


class Clock:
    def __init__(self, target, revision):
        self.delivery = target == "delivery"
        self.revision = revision.encode()
        self.events = []
        self.finished = False
        self.playback = False
        self.overlap = []
        self.invalid = False

    def observe(self, line, elapsed):
        # Allow fixed labels only. Neither command output nor arbitrary arguments
        # belong in the timing report. The exit code always comes from make.
        if self.delivery:
            if line == b"Delivery checks passed for " + self.revision:
                if self.finished:
                    self.invalid = True
                self.finished = True
            match = re.fullmatch(rb"mpx-phase ([a-z_]+) ([0-9]{1,3})", line)
            if match and match[1].decode() in DELIVERY:
                self.event(match[1].decode(), elapsed, int(match[2]))
        else:
            if line == b"Verifying " + self.revision:
                self.event("source", elapsed)
            if line in AFTER:
                self.event(AFTER[line], elapsed)
            if line == b"PASS mpx/playback":
                if self.playback or not self.events or self.events[-1][0] != "profiles_and_lanes":
                    self.invalid = True
                self.playback = True
            if line == b"All local gates passed at " + self.revision:
                if self.finished:
                    self.invalid = True
                self.finished = True
        # Each lane prints its buffered log after it stops. Never add these
        # durations to the containing phase or treat receipt as exact start.
        match = re.fullmatch(rb"== .{1,120}: (passed|FAILED) in (\d{1,7}\.\d)s", line)
        if match and len(self.overlap) >= 4096:
            self.invalid = True
        elif match:
            if match[1] == b"FAILED":
                self.invalid = True
            self.overlap.append([elapsed, round(float(match[2]) * 1e9), match[1] == b"passed"])

    def event(self, name, elapsed, workers=0):
        if self.finished:
            self.invalid = True
        if len(self.events) < len(DELIVERY):
            self.events.append((name, elapsed, workers))
        else:
            self.invalid = True

    def report(self, duration, code):
        stages = DELIVERY if self.delivery else CLIENT
        order = [row[0] for row in self.events]
        complete = (not self.invalid and self.finished and order == stages and
                    (self.delivery or self.playback) and code == 0)
        ends = [row[1] for row in self.events] + [duration]
        return dict(boundaries_complete=complete, exit_code=code, elapsed_ns=duration,
                    missing=[name for name in stages if name not in order],
                    initial_ns=ends[0], spans=[
                        dict(stage=name, start_ns=start, end_ns=end, workers=workers or None)
                        for (name, start, workers), end in zip(self.events, ends[1:])],
                    overlapping_steps=self.overlap)


def run(target, log, clock):
    # Keep a private ordinary file, including on failure. No pipe waiting for a
    # stray descendant to close its inherited output. Sample receipt every 20 ms.
    start = time.monotonic_ns()
    offset = 0
    pending = b""
    with subprocess.Popen(["make", target], stdout=log, stderr=subprocess.STDOUT,
                          env=dict(os.environ, MPX_STAGE_CLOCK="1")) as job:
        while True:
            code = job.poll()
            size = os.fstat(log.fileno()).st_size
            while offset < size:
                chunk = os.pread(log.fileno(), min(size - offset, 65536), offset)
                if not chunk:
                    raise OSError("gate log truncated")
                offset += len(chunk)
                lines = (pending + chunk).split(b"\n")
                pending = lines.pop()
                if len(pending) > 256:
                    pending = b"!"  # never turn the tail of a long line into a marker
                elapsed = time.monotonic_ns() - start
                for line in lines:
                    clock.observe(line, elapsed)
            if code is not None:
                return clock.report(time.monotonic_ns() - start, code)
            time.sleep(0.02)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("target", choices=["delivery", "verify"])
    parser.add_argument("log", help="new private log outside the repository")
    parser.add_argument("--lock-fd", type=int, help="open descriptor for the existing cooperative queue")
    args = parser.parse_args()
    os.umask(0o077)
    # Validate before opening the log, which could itself take the missing fd.
    if args.lock_fd is not None:
        try:
            valid = args.lock_fd >= 3 and stat.S_ISREG(os.fstat(args.lock_fd).st_mode)
        except (OSError, OverflowError):
            valid = False
        if not valid:
            parser.error("--lock-fd requires an inherited queue file descriptor (3 or higher)")
    with open(args.log, "x+b") as log:
        wait = None
        if args.lock_fd is not None:
            start = time.monotonic_ns()
            fcntl.flock(args.lock_fd, fcntl.LOCK_EX)
            wait = time.monotonic_ns() - start
        head = subprocess.check_output(["git", "rev-parse", "HEAD"], text=True).strip()
        if not re.fullmatch("[a-f0-9]{40}", head):
            sys.exit("expected a Git revision")
        before = resource.getrusage(resource.RUSAGE_CHILDREN)
        result = run(args.target, log, Clock(args.target, head))
        after = resource.getrusage(resource.RUSAGE_CHILDREN)
        requested = os.environ.get("MPX_CHECK_JOBS", "auto")
        result.update(target=args.target, revision=head, wait_ns=wait,
                      requested_workers=requested if requested in ("1", "2", "3", "auto") else None,
                      child_user_s=after.ru_utime - before.ru_utime,
                      child_system_s=after.ru_stime - before.ru_stime,
                      input_blocks=after.ru_inblock - before.ru_inblock,
                      output_blocks=after.ru_oublock - before.ru_oublock)
        print(json.dumps(result, separators=(",", ":")))
        code = result["exit_code"]
        return code if code >= 0 else 128 - code


if __name__ == "__main__":
    sys.exit(main())
