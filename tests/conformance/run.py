#!/usr/bin/env python3
"""Conformance runner: run every case in cases.txt under /bin/bash and under flash-sh,
in fresh temp dirs, and compare stdout + exit code.

usage: run.py FLASH_SH_BINARY [--only NAME] [--json out.json] [--ref REFERENCE_BASH] [--mode file|c]

--mode file (default since r4): each case is written to a script file and run as `shell case.sh`.
--mode c: run as `shell -c SCRIPT`. On Windows, Git Bash (MSYS) rewrites backslashes and
  /c/-style paths inside a -c argument before bash sees them, so -c mode reports differences
  that are the reference's, not flash-sh's (e.g. the old read-raw failure).
"""
import json, os, shutil, subprocess, sys, tempfile

HERE = os.path.dirname(os.path.abspath(__file__))


def load_cases():
    cases, name, buf = [], None, []
    for line in open(os.path.join(HERE, "cases.txt"), encoding="utf-8"):
        if line.startswith("### "):
            if name:
                cases.append((name, "".join(buf).rstrip("\n")))
            name, buf = line[4:].strip(), []
        else:
            buf.append(line)
    if name:
        cases.append((name, "".join(buf).rstrip("\n")))
    return cases


def run(shell, script, cwd, home, mode="file"):
    if os.name == "nt":
        # Windows: keep the runner's environment (SystemRoot, PATH with System32 / Git), override the rest
        env = dict(os.environ)
        env.update({"HOME": home, "LC_ALL": "C", "LANG": "C", "TZ": "UTC"})
    else:
        env = {
            "PATH": "/usr/local/bin:/usr/bin:/bin",
            "HOME": home,
            "LC_ALL": "C",
            "LANG": "C",
            "TZ": "UTC",
        }
    try:
        if mode == "c":
            argv = [shell, "-c", script]
        else:
            sp = os.path.join(os.path.dirname(cwd), "case.sh")
            with open(sp, "w", encoding="utf-8", newline="\n") as f:
                f.write(script + "\n")
            argv = [shell, sp]
        p = subprocess.run(argv, cwd=cwd, env=env, capture_output=True, timeout=20)
        return p.returncode, p.stdout.decode("utf-8", "replace"), p.stderr.decode("utf-8", "replace")
    except subprocess.TimeoutExpired:
        return "TIMEOUT", "", ""


def main():
    fsh = os.path.abspath(sys.argv[1])
    only = sys.argv[sys.argv.index("--only") + 1] if "--only" in sys.argv else None
    out_json = sys.argv[sys.argv.index("--json") + 1] if "--json" in sys.argv else None
    ref = sys.argv[sys.argv.index("--ref") + 1] if "--ref" in sys.argv else "/bin/bash"
    mode = sys.argv[sys.argv.index("--mode") + 1] if "--mode" in sys.argv else "file"
    results = []
    for name, script in load_cases():
        if only and name != only:
            continue
        res = {}
        for label, sh in (("bash", ref), ("flash", fsh)):
            d = tempfile.mkdtemp(prefix=f"fs-{label}-")
            home = os.path.join(d, "home")
            work = os.path.join(d, "work")
            os.makedirs(home)
            os.makedirs(work)
            res[label] = run(sh, script, work, home, mode)
            shutil.rmtree(d, ignore_errors=True)
        ok = res["bash"][0] == res["flash"][0] and res["bash"][1] == res["flash"][1]
        results.append({"name": name, "ok": ok, "bash": res["bash"], "flash": res["flash"]})
        if not ok:
            print(f"FAIL {name}")
            print(f"  bash  rc={res['bash'][0]} out={res['bash'][1]!r}")
            print(f"  flash rc={res['flash'][0]} out={res['flash'][1]!r} err={res['flash'][2][:300]!r}")
    passed = sum(r["ok"] for r in results)
    print(f"\nconformance ({mode} mode): {passed}/{len(results)} passed ({100.0*passed/max(1,len(results)):.1f}%)")
    if out_json:
        json.dump({"passed": passed, "total": len(results), "results": results}, open(out_json, "w", encoding="utf-8"), ensure_ascii=False, indent=1)


if __name__ == "__main__":
    main()
