#!/usr/bin/env python3
"""Run Windows Agent suites and check the actual bytes of known CRLF differences."""
import argparse
from collections import Counter
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile


TESTS = Path(__file__).resolve().parents[1]
CRLF = TESTS.parent / "docs/compat/logs/agent-windows-2026-12-29/crlf.json"
PYTHON = [sys.executable, "-X", "utf8", "-B"]


def collect(out, name, args):
    # Never read a previous run's JSON if the driver fails before writing it.
    with tempfile.TemporaryDirectory(dir=out) as tmp:
        report = Path(tmp) / (name + ".json")
        rc = subprocess.run([*args, "--json", report]).returncode
        if rc not in (0, 1) or not report.is_file():
            raise SystemExit(f"{name} could not complete (exit {rc})")
        data = json.loads(report.read_bytes())
        report.replace(out / report.name)
        return data


def expected(row):
    return dict(rc=row["rc"], out=row["stdout"], err=row["stderr"],
                files={path: ["file", data.encode().hex()] for path, data in row["files"].items()})


def check_lines(case, run, baseline):
    known = baseline.get(case["id"])
    if known is None:
        return "FAIL" if run["diff"] else "PASS"
    # A plain "files" difference could also hide missing lines or changed offsets.
    if case["script"] != known["script"] or run["flash"] != expected(known["candidate"]):
        return "FAIL"
    if not run["diff"]:
        return "PASS"
    return "CRLF" if run["bash"] == expected(known["git_bash"]) else "FAIL"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("exe", type=Path)
    parser.add_argument("--bash", type=Path, default=Path(r"C:\Program Files\Git\bin\bash.exe"))
    parser.add_argument("--jq", type=Path, help="also compare built-in jq with a native Windows jq")
    parser.add_argument("--mcp", type=Path, help="also use the server in this unpacked MCP package")
    parser.add_argument("--out", type=Path, default=Path("target/agent-checks"))
    args = parser.parse_args()
    if os.name != "nt":
        parser.error("requires Windows")
    exe = args.exe.resolve(strict=True)
    out = args.out
    out.mkdir(parents=True, exist_ok=True)
    baseline = {r["id"]: r for r in json.loads(CRLF.read_bytes())}
    results = {}
    failures = []

    def record(suite, name, status):
        results.setdefault(suite, Counter())[status] += 1
        if status == "FAIL":
            failures.append(f"{suite}/{name}")

    ntfs = collect(out, "ntfs", [*PYTHON, TESTS / "windows/agent_ntfs.py", exe])
    for row in ntfs["results"]:
        record("ntfs", row["name"], row["status"])

    for suite in ("agent-shell", "agent-lines"):
        command = [*PYTHON, TESTS / "compat-edge/run.py", exe, "--ref", args.bash, "--suite", suite]
        for suffix, flags in (("", []), ("-noinproc", ["--modes", "c", "--no-inproc"])):
            run = collect(out, suite + suffix, command + flags)
            if suite == "agent-lines" and not baseline.keys() <= {c["id"] for c in run["cases"]}:
                raise SystemExit("CRLF cases missing from agent-lines")
            for case in run["cases"]:
                for mode, result in case["modes"].items():
                    record(suite, case["id"] + "/" + mode + suffix, check_lines(case, result, baseline))

    if args.jq:
        jq = collect(out, "jq-raw", [*PYTHON, TESTS / "jq/edge_run.py", "--agent-raw",
                                     "--flash", exe, "--jq", args.jq])
        for row in jq["results"]:
            record("jq-raw", row["case"]["tag"], "FAIL" if row["diff"] else "PASS")
    if args.mcp:
        mcp = collect(out, "mcp", ["node", TESTS / "windows/agent_mcp.mjs", args.mcp, "--exe", exe])
        for row in mcp["results"]:
            record("mcp", row["name"] + "/" + row["mode"], row["status"])

    counts = sum(results.values(), Counter())
    summary = dict(engine_sha256=hashlib.sha256(exe.read_bytes()).hexdigest(),
                   suites=results, total=counts.total(), passed=counts["PASS"], crlf=counts["CRLF"],
                   skipped=counts["SKIP"], failed=counts["FAIL"], failures=failures)
    (out / "summary.json").write_text(json.dumps(summary, indent=2) + "\n", encoding="utf8")
    print(f"Windows Agent: {counts.total()} checks, {dict(counts)}. Reports in {out}")
    for failure in failures:
        print("FAIL", failure)
    return int(bool(failures))


if __name__ == "__main__":
    sys.exit(main())
