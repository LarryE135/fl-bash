#!/usr/bin/env python3
"""Windows benchmarks: median wall time (ms) of `<shell> -c <script>`.
usage: python winbench.py --json out.json label=C:\\path\\shell.exe [label=...]
Labels starting with 'pwsh' only run the startup case (`-NoProfile -Command exit`)."""
import json, statistics, subprocess, sys, time, os

CASES = [
    ("startup", "true", 40),
    ("arith_loop", 'x=0; for i in $(seq 1 20000); do x=$((x+i)); done; echo $x', 3),
    ("pipeline", "seq 1 200000 | grep 7 | wc -l", 5),
    ("echo_printf", 'for i in $(seq 1 5000); do echo "line $i"; printf "%s %d\\n" abc $i; done', 3),
    ("extern_100", 'for i in $(seq 1 100); do hostname.exe >/dev/null; done', 3),
    ("string_ops", 's=; for i in $(seq 1 5000); do s="${s}a"; v=${s:0:3}; [[ $v == aaa ]] && n=$((n+1)); done; echo ${#s} $n', 3),
    ("func_calls", 'f(){ local a=$1; r=$((a*2)); }; for i in $(seq 1 10000); do f $i; done; echo $r', 3),
    ("coreutil_200", 'for i in $(seq 1 200); do cat /dev/null; done', 3),
    ("agent_mix", 'mkdir -p d && for i in $(seq 1 30); do echo "x $i" > d/f$i.txt; done; grep -l 1 d/*.txt | wc -l; ls d | head -3; cat d/f1.txt | sed s/x/y/; find d -name "*.txt" | sort | tail -1; rm -rf d', 5),
]


def bench(cmd, n):
    ts, out, rc = [], b"", 0
    for _ in range(n):
        t = time.perf_counter()
        p = subprocess.run(cmd, stdout=subprocess.PIPE, stderr=subprocess.PIPE, timeout=300)
        ts.append((time.perf_counter() - t) * 1000)
        out, rc = p.stdout[-80:], p.returncode
    return round(statistics.median(ts), 2), out, rc


def main():
    a = sys.argv[1:]
    js = None
    if a and a[0] == "--json":
        js, a = a[1], a[2:]
    shells = [x.split("=", 1) for x in a]
    res = {}
    for label, exe in shells:
        res[label] = {}
        for name, script, n in CASES:
            if label.startswith("pwsh"):
                if name != "startup":
                    continue
                cmd = [exe, "-NoLogo", "-NoProfile", "-NonInteractive", "-Command", "exit"]
            elif label.startswith("cmd"):
                if name != "startup":
                    continue
                cmd = [exe, "/d", "/c", "exit 0"]
            else:
                cmd = [exe, "-c", script]
            try:
                m, out, rc = bench(cmd, n)
            except Exception as e:
                m, out, rc = None, repr(e).encode(), -1
            res[label][name] = m
            print(f"{label:12s} {name:14s} {m!s:>10} ms rc={rc} out={out.strip()[-40:]!r}", flush=True)
    if js:
        json.dump(res, open(js, "w"), indent=1)
    names = [c[0] for c in CASES]
    lines = ["| case | " + " | ".join(l for l, _ in shells) + " |", "|---|" + "---|" * len(shells)]
    for nm in names:
        lines.append(f"| {nm} | " + " | ".join("" if res[l].get(nm) is None else f"{res[l][nm]}" for l, _ in shells) + " |")
    table = "\n".join(lines)
    print("\n" + table)
    if os.environ.get("GITHUB_STEP_SUMMARY"):
        with open(os.environ["GITHUB_STEP_SUMMARY"], "a", encoding="utf-8") as f:
            f.write("\n### Benchmarks (median ms, Windows runner)\n\n" + table + "\n")


main()
