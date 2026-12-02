#!/usr/bin/env python3
"""Linux 上跑题目集（开发用；Windows 上用 winsuite/run.ps1）。
  python3 run_linux.py SHELL [--json out.json] [--only 类别或题名前缀] [-j 4] [--fail-list]
与 .out 和题头 @exit 比较；跳过 @platform windows 的题。环境与 gen.py 一致（LC_ALL=C.UTF-8, TZ=UTC）。"""
import concurrent.futures as cf, json, os, shutil, subprocess, sys, tempfile, time, difflib

HERE = os.path.dirname(os.path.abspath(__file__))
CASES = os.path.normpath(os.path.join(HERE, "..", "winsuite", "cases"))


def meta(path):
    m = {"refdiff": []}
    for line in open(path, encoding="utf-8"):
        if not line.startswith("# @"):
            break
        k, _, v = line[3:].partition(":")
        v = v.strip()
        if k == "refdiff":
            m["refdiff"].append(v)
        else:
            m[k] = v
    return m


def run_one(shell, sh, awkdir):
    base = sh[:-3]
    m = meta(sh)
    root = tempfile.mkdtemp(prefix="ws-")
    home, work, tmp = (os.path.join(root, x) for x in ("home", "work", "tmp"))
    for x in (home, work, tmp):
        os.makedirs(x)
    sp = os.path.join(root, "case.sh")
    shutil.copy(sh, sp)
    env = {"PATH": f"{awkdir}:/usr/local/bin:/usr/bin:/bin", "HOME": home, "TMPDIR": tmp, "LC_ALL": "C.UTF-8",
           "LANG": "C.UTF-8", "TZ": "UTC", "TERM": "dumb", "GIT_CONFIG_NOSYSTEM": "1"}
    stdin = open(base + ".stdin", "rb") if os.path.exists(base + ".stdin") else subprocess.DEVNULL
    t = time.perf_counter()
    try:
        p = subprocess.run([shell, sp], cwd=work, env=env, stdin=stdin, capture_output=True,
                           timeout=int(m.get("timeout", 10)))
        out, code, err = p.stdout, p.returncode, p.stderr
    except subprocess.TimeoutExpired:
        out, code, err = b"", "TIMEOUT", b""
    el = time.perf_counter() - t
    shutil.rmtree(root, ignore_errors=True)
    exp = open(base + ".out", "rb").read()
    ok = out == exp and str(code) == m["exit"]
    rel = os.path.relpath(base, CASES)
    d = ""
    if not ok:
        d = "".join(difflib.unified_diff(exp.decode("utf-8", "replace").splitlines(True),
                                         out.decode("utf-8", "replace").splitlines(True), "expected", "actual", n=1))
        d = d[:1500] + f"\nexit: expected {m['exit']} got {code}\nstderr: {err.decode('utf-8','replace')[:300]}"
    return {"id": rel, "category": m["category"], "ok": ok, "secs": round(el, 3), "diff": d}


def main():
    shell = os.path.abspath(sys.argv[1])
    a = sys.argv[2:]
    js = a[a.index("--json") + 1] if "--json" in a else None
    only = a[a.index("--only") + 1] if "--only" in a else ""
    jobs = int(a[a.index("-j") + 1]) if "-j" in a else 4
    files = []
    for dp, _, fs in os.walk(CASES):
        for f in fs:
            if f.endswith(".sh"):
                p = os.path.join(dp, f)
                if os.path.relpath(p, CASES).startswith(only) and meta(p).get("platform") != "windows":
                    files.append(p)
    files.sort()
    awkdir = tempfile.mkdtemp(prefix="ws-awk-")
    os.symlink(shutil.which("gawk") or "/usr/bin/awk", os.path.join(awkdir, "awk"))
    with cf.ThreadPoolExecutor(jobs) as ex:
        res = list(ex.map(lambda f: run_one(shell, f, awkdir), files))
    cats = {}
    for r in res:
        c = cats.setdefault(r["category"], [0, 0])
        c[1] += 1
        c[0] += r["ok"]
    fails = [r for r in res if not r["ok"]]
    if "--fail-list" in a:
        for r in fails:
            print("FAIL", r["id"])
    elif "--quiet" not in a:
        for r in fails:
            print("=" * 60 + "\nFAIL " + r["id"] + "\n" + r["diff"])
    print(" ".join(f"{k}:{v[0]}/{v[1]}" for k, v in sorted(cats.items())))
    n = sum(r["ok"] for r in res)
    print(f"winsuite(linux): {n}/{len(res)} passed")
    if js:
        json.dump({"passed": n, "total": len(res), "categories": cats, "results": res}, open(js, "w"), indent=0)


main()
