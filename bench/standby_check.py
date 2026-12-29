#!/usr/bin/env python3
"""Compare cold CLI and ready one-shot flash-sh workers. All scripts use builtins only.

    python bench/standby_check.py ./flash-sh --baseline ./old-flash-sh --runs 50 --warmup 5

Cold includes process creation. Warm starts at dispatch of a prebuilt frame after
FSHR. Both include pipe I/O and process exit. Validation is outside the timer.
Each row alternates AB/BA. The p95 uses nearest rank. Delta is B/A - 1 for medians.
"""
import argparse
from concurrent.futures import ThreadPoolExecutor, TimeoutError
import json
import math
import os
from pathlib import Path
import statistics
import struct
import subprocess
import time


def field(text):
    data = text.encode("utf-8")
    return struct.pack("<I", len(data)) + data


def send_and_wait(proc, frame):
    if frame is not None:
        with proc.stdin:  # EOF terminates the single request.
            proc.stdin.write(frame)
    return proc.wait()


def measure(pool, env, argv, frame=None):
    stdin = subprocess.PIPE if frame is not None else subprocess.DEVNULL
    start = time.perf_counter_ns()
    with subprocess.Popen(argv, env=env, stdin=stdin, stdout=subprocess.PIPE,
                          stderr=subprocess.PIPE) as proc:
        try:
            # Drain both pipes independently, even while sending a large FSH1 environment.
            err = pool.submit(proc.stderr.read)
            if frame is not None:
                ready = pool.submit(proc.stdout.read, 4).result(timeout=10)
                if ready != b"FSHR":
                    raise RuntimeError(f"expected FSHR, got {ready!r}")
            out = pool.submit(proc.stdout.read)
            if frame is not None:
                start = time.perf_counter_ns()
            rc = pool.submit(send_and_wait, proc, frame).result(timeout=10)
            stdout, stderr = out.result(timeout=10), err.result(timeout=10)
            elapsed = (time.perf_counter_ns() - start) / 1e6
        finally:
            if proc.poll() is None:
                proc.kill()
    return elapsed, rc, stdout, stderr


def stats(samples):
    ordered = sorted(samples)
    return statistics.median(ordered), ordered[math.ceil(len(ordered) * 0.95) - 1]


def validate(rc, out, err, status, expected):
    if rc != status or err:
        raise ValueError(f"expected exit {status}, got {rc}, stderr={err[:300]!r}")
    if expected is None:
        if out != b"ok\n":
            raise ValueError(f"unexpected stdout {out[:300]!r}")
        return
    report = json.loads(out.decode("utf-8"))
    if (not isinstance(report, dict) or report.get("safe") is not expected["safe"]
            or any(report.get(k) != v for k, v in expected.items())):
        raise ValueError(f"unexpected report {out[:500]!r}")
    return report


def compare(pool, env, args, name, first, second, status=0, expected=None):
    times = [[], []]
    for i in range(args.warmup + args.runs):
        outputs = []
        for j in (i % 2, 1 - i % 2):  # Alternate AB / BA, including warmups.
            job = (first, second)[j]
            label = f"{name} {'AB'[j]} (round {i + 1} including warmup)"
            try:
                ms, rc, out, err = measure(pool, env, *job)
                outputs.append(validate(rc, out, err, status, expected))
            except TimeoutError:
                raise SystemExit(f"{label}: timed out") from None
            except (OSError, RuntimeError, ValueError) as e:
                raise SystemExit(f"{label}: {e}") from None
            if i >= args.warmup:
                times[j].append(ms)
        if outputs[0] != outputs[1]:
            raise SystemExit(f"{name}: CLI and FSC1 reports differ: {outputs!r}")
    a, p95a = stats(times[0])
    b, p95b = stats(times[1])
    print(f"{name:<32} {a:10.3f} {p95a:9.3f} {b:10.3f} {p95b:9.3f} {b / a - 1:+9.1%}", flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("exe", type=Path, help="candidate flash-sh binary")
    parser.add_argument("--baseline", type=Path, help="older binary for execution comparisons")
    parser.add_argument("--runs", type=int, default=50)
    parser.add_argument("--warmup", type=int, default=5)
    args = parser.parse_args()
    if args.runs < 1 or args.warmup < 0:
        parser.error("--runs must be positive and --warmup nonnegative")
    exe = str(args.exe.resolve())
    env = dict(os.environ)
    for key in ("BASH_ENV", "FLASH_SH_APPLET", "FLASH_SH_ENCODED", "FLASH_SH_EXTRA_FDS"):
        env.pop(key, None)

    print(f"Candidate: {exe}   runs={args.runs} warmup={args.warmup}")
    print("Wall ms through output and exit. CLI includes spawn. Standby starts after FSHR.")
    print(f"{'Case (A -> B)':<32} {'A median':>10} {'A p95':>9} {'B median':>10} {'B p95':>9} {'med delta':>9}")
    with ThreadPoolExecutor(3) as pool:
        for name, script, mode, safe, commands in [
            ("read-only", "printf %s 你好 && echo ok", 0, True, ["printf", "echo"]),
            ("denied", "printf -v result %s denied", 0, False, ["printf"]),
            ("inspect", 'printf -v result %s ok && echo "$result" >&2', 1, False, ["printf", "echo"]),
        ]:
            flags = ["--inspect"] if mode else ["--check=read-only", "--json"]
            cli = ([exe, *flags, "-c", script],)
            warm = ([exe, "--standby"], b"FSC1" + bytes([mode]) + field(script))
            expected = dict(mode="inspect" if mode else "read-only", safe=safe, commands=commands,
                            verdict="read-only" if safe else "denied")
            status = 0 if mode or safe else 1
            compare(pool, env, args, f"{name} (CLI -> FSC1)", cli, warm, status, expected)

        script = "printf 'ok\\n'"
        # Zero timeout, inherited cwd, same sanitized environment as -c.
        frame = (b"FSH1" + struct.pack("<Q", 0) + field("") + field(script)
                 + struct.pack("<I", len(env)) + b"".join(field(k) + field(v) for k, v in env.items()))
        cold = ([exe, "-c", script],)
        warm = ([exe, "--standby"], frame)
        if args.baseline:
            old = str(args.baseline.resolve())
            print(f"Baseline: {old}")
            compare(pool, env, args, "-c (baseline -> candidate)", ([old, "-c", script],), cold)
            compare(pool, env, args, "FSH1 (baseline -> candidate)", ([old, "--standby"], frame), warm)
        else:
            compare(pool, env, args, "exec (-c -> FSH1)", cold, warm)


if __name__ == "__main__":
    main()
