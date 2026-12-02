#!/usr/bin/env python3
"""Differential runner: bash vs flash-sh (default) vs flash-sh (FLASH_SH_READ_BYTES=1).
usage: difftest.py FLASH_BIN CASES.txt [--json out.json] [-j N] [--reps R]
Each case runs as a script file in a fresh temp dir. Compares stdout bytes + exit code.
"""
import json, os, shutil, subprocess, sys, tempfile
from concurrent.futures import ThreadPoolExecutor


def load(p):
    cases, name, buf = [], None, []
    for line in open(p, encoding="utf-8"):
        if line.startswith("### "):
            if name:
                cases.append((name, "".join(buf).rstrip("\n")))
            name, buf = line[4:].strip(), []
        else:
            buf.append(line)
    if name:
        cases.append((name, "".join(buf).rstrip("\n")))
    return cases


def run(argv0, script, extra_env=None):
    d = tempfile.mkdtemp(prefix="dt-", dir=os.environ.get("DT_TMP"))
    try:
        home, work = os.path.join(d, "home"), os.path.join(d, "work")
        os.makedirs(home); os.makedirs(work)
        env = {"PATH": "/usr/local/bin:/usr/bin:/bin", "HOME": home, "LC_ALL": "C", "LANG": "C", "TZ": "UTC", "TMPDIR": d}
        if extra_env:
            env.update(extra_env)
        sp = os.path.join(d, "case.sh")
        with open(sp, "w", encoding="utf-8", newline="\n") as f:
            f.write(script + "\n")
        try:
            p = subprocess.run([argv0, sp], cwd=work, env=env, capture_output=True, timeout=30, stdin=subprocess.DEVNULL)
            return p.returncode, p.stdout, p.stderr
        except subprocess.TimeoutExpired:
            return "TIMEOUT", b"", b""
    finally:
        shutil.rmtree(d, ignore_errors=True)


def one(fsh, case):
    name, script = case
    b = run("/bin/bash", script)
    f = run(fsh, script)
    y = run(fsh, script, {"FLASH_SH_READ_BYTES": "1"})
    return {
        "name": name,
        "bash_vs_flash": b[0] == f[0] and b[1] == f[1],
        "flash_vs_bytes": f[0] == y[0] and f[1] == y[1],
        "bash": [b[0], b[1].decode("utf-8", "replace"), b[2].decode("utf-8", "replace")[:400]],
        "flash": [f[0], f[1].decode("utf-8", "replace"), f[2].decode("utf-8", "replace")[:400]],
        "bytes": [y[0], y[1].decode("utf-8", "replace"), y[2].decode("utf-8", "replace")[:400]],
    }


def main():
    fsh = os.path.abspath(sys.argv[1])
    cases = load(sys.argv[2])
    j = int(sys.argv[sys.argv.index("-j") + 1]) if "-j" in sys.argv else 2
    out = sys.argv[sys.argv.index("--json") + 1] if "--json" in sys.argv else None
    with ThreadPoolExecutor(j) as ex:
        res = list(ex.map(lambda c: one(fsh, c), cases))
    nb = sum(r["bash_vs_flash"] for r in res)
    ny = sum(r["flash_vs_bytes"] for r in res)
    for r in res:
        if not (r["bash_vs_flash"] and r["flash_vs_bytes"]):
            print(f"DIFF {r['name']} bash==flash:{r['bash_vs_flash']} flash==bytes:{r['flash_vs_bytes']}")
            print(f"  bash  rc={r['bash'][0]} out={r['bash'][1]!r}")
            print(f"  flash rc={r['flash'][0]} out={r['flash'][1]!r} err={r['flash'][2][:200]!r}")
            if not r["flash_vs_bytes"]:
                print(f"  bytes rc={r['bytes'][0]} out={r['bytes'][1]!r}")
    print(f"\nbash==flash {nb}/{len(res)}; flash(default)==flash(READ_BYTES=1) {ny}/{len(res)}")
    if out:
        json.dump(res, open(out, "w"), ensure_ascii=False, indent=1)


if __name__ == "__main__":
    main()
