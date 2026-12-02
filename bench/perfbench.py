#!/usr/bin/env python3
"""perf/flash-sh 基准：中位数墙钟时间（ms），`<shell> -c <script>`。
用法：perfbench.py [--json out.json] [--quick] [--only a,b] shell1 [shell2 ...]
数据文件放 /tmp/fsh-bench/（自动生成：lines100k.txt = seq 1 100000）。
工作目录默认 /tmp/fsh-bench（本地盘）；BENCH_CWD=目录 可改（如慢的网络盘，用来暴露每条命令的文件系统探测）。"""
import json, os, statistics, subprocess, sys, time

D = "/tmp/fsh-bench"
LINES = f"{D}/lines100k.txt"
REC = f"{D}/rec100k.txt"   # 100k 行 "k<i%1000> <i> <i*7%1000>"，给 awk 按字段过滤 / 计数用

CASES = [
    ("startup",       ":", 60),
    ("arith_test",    'i=0; while [ $i -lt 100000 ]; do i=$((i+1)); done; echo $i', 5),
    ("arith_dbrack",  'i=0; while [[ $i -lt 100000 ]]; do i=$((i+1)); done; echo $i', 5),
    ("arith_dparen",  'i=0; while (( i < 100000 )); do i=$((i+1)); done; echo $i', 5),
    ("arith_pure",    'i=0; while (( i < 100000 )); do (( i++ )); done; echo $i', 5),
    ("func_50k",      'f(){ local a=$1; r=$((a+1)); }; i=0; while (( i < 50000 )); do f $i; i=$((i+1)); done; echo $r', 5),
    ("while_read",    f'n=0; while IFS= read -r l; do n=$((n+1)); done < {LINES}; echo $n', 5),
    ("awk_sum",       f"awk '{{s+=$1}} END{{print s}}' {LINES}", 7),
    ("awk_filter",    f"awk '$3 > 500 {{n++}} END{{print n}}' {REC}", 7),
    ("awk_count",     f"awk '{{c[$1]++}} END{{for (k in c) n++; print n, c[\"k7\"]}}' {REC}", 7),
    ("str_concat",    's=; for i in $(seq 1 20000); do s="${s}a"; done; echo ${#s}', 5),
    ("for_seq",       'n=0; for i in $(seq 1 50000); do :; done; echo $i', 5),
    ("echo_redir",    f'for i in $(seq 1 20000); do echo "line $i"; done > {D}/out.txt; echo done', 5),
]

def prep():
    os.makedirs(D, exist_ok=True)
    if not os.path.exists(LINES):
        with open(LINES, "w") as f:
            f.write("".join(f"{i}\n" for i in range(1, 100001)))
    if not os.path.exists(REC):
        with open(REC, "w") as f:
            f.write("".join(f"k{i % 1000} {i} {i * 7 % 1000}\n" for i in range(1, 100001)))

def bench(shell, script, n):
    env = {"PATH": "/usr/local/bin:/usr/bin:/bin", "LC_ALL": "C", "HOME": "/tmp"}
    ts = []
    out = None
    for _ in range(n):
        t = time.perf_counter()
        p = subprocess.run([shell, "-c", script], stdout=subprocess.PIPE, stderr=subprocess.PIPE, env=env, cwd=os.environ.get("BENCH_CWD", D))
        ts.append((time.perf_counter() - t) * 1000)
        out = (p.stdout + p.stderr)[-60:]
    return statistics.median(ts), out

def main():
    args = sys.argv[1:]
    js = None; quick = False; only = None
    while args and args[0].startswith("--"):
        a = args.pop(0)
        if a == "--json": js = args.pop(0)
        elif a == "--quick": quick = True
        elif a == "--only": only = set(args.pop(0).split(","))
    prep()
    res = {}
    for sh in args:
        res[sh] = {}
        for name, script, n in CASES:
            if only and name not in only: continue
            if quick: n = max(3, n // 3)
            m, out = bench(sh, script, n)
            res[sh][name] = round(m, 2)
            print(f"{os.path.basename(os.path.dirname(sh)) + '/' + os.path.basename(sh):28s} {name:13s} {m:9.2f} ms  out={out.strip()[-30:]!r}", flush=True)
    if js:
        json.dump(res, open(js, "w"), indent=1)

main()
