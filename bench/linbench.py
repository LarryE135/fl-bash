#!/usr/bin/env python3
"""Micro-benchmarks: median wall time (ms) of `<shell> -c <script>`.
usage: linbench.py [--json out.json] [--quick] shell1 [shell2 ...]"""
import json, os, statistics, subprocess, sys, time

CASES = [
    ("startup",   "true", 60),
    ("arith_loop", 'x=0; for i in $(seq 1 100000); do x=$((x+i)); done; echo $x', 5),
    ("pipeline",  "seq 1 200000 | grep 7 | wc -l", 10),
    ("echo_printf", 'for i in $(seq 1 20000); do echo "line $i"; printf "%s %d\\n" abc $i; done', 5),
    ("extern_100", 'for i in $(seq 1 100); do /bin/true; done', 5),
    ("string_ops", 's=; for i in $(seq 1 20000); do s="${s}a"; v=${s:0:3}; [[ $v == aaa ]] && n=$((n+1)); done; echo ${#s} $n', 5),
    ("func_calls", 'f(){ local a=$1; r=$((a*2)); }; for i in $(seq 1 30000); do f $i; done; echo $r', 5),
    ("coreutil_200", 'for i in $(seq 1 200); do cat /dev/null; done', 5),
]

def bench(shell, script, n):
    env = {"PATH": "/usr/local/bin:/usr/bin:/bin", "LC_ALL": "C", "HOME": "/tmp"}
    ts = []
    out = None
    for _ in range(n):
        t = time.perf_counter()
        p = subprocess.run([shell, "-c", script], stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, env=env)
        ts.append((time.perf_counter() - t) * 1000)
        out = p.stdout[-200:]
    return statistics.median(ts), out

def main():
    args = sys.argv[1:]
    js = None
    if args and args[0] == "--json":
        js = args[1]; args = args[2:]
    quick = False
    if args and args[0] == "--quick":
        quick = True; args = args[1:]
    res = {}
    for sh in args:
        res[sh] = {}
        for name, script, n in CASES:
            if quick: n = max(3, n // 3)
            m, out = bench(sh, script, n)
            res[sh][name] = round(m, 2)
            print(f"{os.path.basename(sh):12s} {name:14s} {m:9.2f} ms  out={out.strip()[-40:]!r}", flush=True)
    if js:
        json.dump(res, open(js, "w"), indent=1)

main()
