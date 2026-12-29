#!/usr/bin/env python3
"""Windows data-safety checks. Python 3.10+ agent_ntfs.py EXE [--json report.json]."""

import argparse
import ctypes
import json
import os
from pathlib import Path
import stat
import subprocess
import sys
import tempfile
from contextlib import contextmanager
from dataclasses import dataclass
from unittest import SkipTest


@dataclass
class Case:
    name: str
    command: str
    before: dict[str, str]
    # Equal labels mean hard links. A leading + means a separate copy of those bytes.
    # An unchanged label must retain its original file ID even across renames.
    after: dict[str, str] | None = None
    rc: int = 0
    readonly: tuple[str, ...] = ()
    lock: str = ""
    alias: tuple[str, str] | None = None
    answers: bytes = b""
    deep: bool = False


def cases():
    for tool, flags in (("cp", "-b"), ("mv", "-b"), ("ln", "-fb")):
        yield Case(f"{tool}-unicode-backup-is-source", f"{tool} {flags} -S é dÉ d",
                   {"dÉ": "new", "d": "old"}, rc=1, alias=("dÉ", "dé"))
        yield Case(f"{tool}-unicode-exact-control", f"{tool} {flags} -S É dÉ d",
                   {"dÉ": "new", "d": "old"}, rc=1)
        yield Case(f"{tool}-unicode-backup-with-peer", f"{tool} {flags} -S σ dΣ d",
                   {"dΣ": "new", "peer": "new", "d": "old"}, rc=1, alias=("dΣ", "dσ"))
        short = ("report live.txt", "REPORT~1.TXT")
        yield Case(f"{tool}-short-backup-is-source", f"{tool} {flags} -S '~1.TXT' 'report live.txt' REPORT",
                   {short[0]: "new", "REPORT": "old"}, rc=1, alias=short)
        yield Case(f"{tool}-short-destination-is-source", f"{tool} {flags} 'report live.txt' REPORT~1.TXT",
                   {short[0]: "new"}, rc=1, alias=short)
        # The later operand is itself a same-file operation. Exit status alone
        # cannot detect the first backup overwriting that still-pending source.
        yield Case(f"{tool}-unicode-backup-is-later-source", f"{tool} {flags} -S é a/d out/dÉ out",
                   {"a/d": "first", "out/d": "old", "out/dÉ": "next"}, rc=1, alias=("out/dÉ", "out/dé"))
        yield Case(f"{tool}-short-backup-is-later-source",
                   f"{tool} {flags} -S '~1.TXT' a/REPORT 'out/report live.txt' out",
                   {"a/REPORT": "first", "out/REPORT": "old", "out/report live.txt": "next"},
                   rc=1, alias=("out/report live.txt", "out/REPORT~1.TXT"))
        # The first source has already been moved when the second needs a
        # backup. Its output may now be the only copy of the original bytes.
        for tag, first, second, suffix, alias in (
            ("simple", "item~", "item", "", None),
            ("unicode", "dÉ", "d", "-S é", ("a/dÉ", "a/dé")),
            ("short", "report live.txt", "REPORT", "-S '~1.TXT'", ("a/report live.txt", "a/REPORT~1.TXT")),
        ):
            # Creating a hard link need not allocate an 8.3 name.
            if tag == "short" and tool == "ln":
                continue
            files = {f"a/{first}": "first", f"b/{second}": "second", f"out/{second}": "old"}
            result = {**files, f"out/{first}": "+first" if tool == "cp" else "first"}
            if tool == "mv":
                del result[f"a/{first}"]
            yield Case(f"{tool}-{tag}-backup-is-earlier-output",
                       f"{tool} {flags} {suffix} 'a/{first}' b/{second} out",
                       files, result, rc=1, alias=alias)
        # The second name should not alias the first merely because Unicode
        # full uppercasing expands ß to SS.
        pair = {"a/straße": "one", "b/STRASSE": "two", "out/guard": "guard"}
        result = {"out/straße": "+one" if tool == "cp" else "one",
                  "out/STRASSE": "+two" if tool == "cp" else "two", "out/guard": "guard"}
        if tool != "mv":
            result.update(pair)
        yield Case(f"{tool}-distinct-unicode-outputs", f"{tool} a/straße b/STRASSE out", pair, result)
        if tool in ("cp", "mv"):
            pair = {"a/report live.txt": "one", "b/REPORT~1.TXT": "two", "out/guard": "guard"}
            result = {**pair, "out/report live.txt": "+one" if tool == "cp" else "one"}
            if tool == "mv":
                del result["a/report live.txt"]
            for deep in (False, True):
                label = "deep-" if deep else ""
                yield Case(f"{tool}-{label}short-output-collision", f"{tool} 'a/report live.txt' b/REPORT~1.TXT out",
                           pair, result, rc=1, alias=("a/report live.txt", "a/REPORT~1.TXT"), deep=deep)
        files = {"src": "new", "dst": "old", "dst~": "previous",
                 "archive/prior": "previous", "archive/live": "old"}
        yield Case(f"{tool}-locked-prior-backup", f"{tool} {flags} src dst",
                   files, rc=1, lock="dst~")
        yield Case(f"{tool}-locked-live-with-peer", f"{tool} {flags} src dst",
                   files, rc=1, lock="dst")
        replaced = {**files, "dst~": "old", "dst": "+new" if tool == "cp" else "new"}
        if tool == "mv":
            del replaced["src"]
        yield Case(f"{tool}-rotate-readonly-backup", f"{tool} {flags} src dst",
                   files, replaced, readonly=("previous",))

        files = {"a/É": "first", "b/é": "second", "out/guard": "guard"}
        result = {**files, "out/É": "+first" if tool == "cp" else "first"}
        if tool == "mv":
            del result["a/É"]
        yield Case(f"{tool}-colliding-unicode-outputs", f"{tool} a/É b/é out",
                   files, result, rc=1, alias=("a/É", "a/é"))

        files = {"a": "one", "b": "two", "out/a": "old", "out/b": "old",
                 "save/b": "old", "out/b~": "previous"}
        result = {**files, "out/a~": "old", "out/a": "+one" if tool == "cp" else "one"}
        if tool == "mv":
            del result["a"]
        yield Case(f"{tool}-eof-after-first-backup", f"{tool} -ib a b out",
                   files, result, rc=1, answers=b"yes\n")

    files = {"in/a": "payload", "in/sub/b": "payload", "in/sub/c": "other",
             "snapshot/a": "payload"}
    yield Case("archive-nested-alias", "cp -a in out", files,
               {**files, "out/a": "+payload", "out/sub/b": "+payload", "out/sub/c": "+other"})
    yield Case("recursive-hardlink-copy", "cp -Rl in out", files,
               {**files, "out/a": "payload", "out/sub/b": "payload", "out/sub/c": "other"})
    yield Case("rm-decline-before-linked-sibling", "rm -i in/a in/sub/b", files,
               {k: v for k, v in files.items() if k != "in/sub/b"}, answers=b"n\ny\n")
    yield Case("rm-once-eof", "rm -I in/a in/sub/b in/sub/c snapshot/a", files)
    yield Case("mv-case-preserves-peer", "mv in/a in/A", files,
               {**{k: v for k, v in files.items() if k != "in/a"}, "in/A": "payload"},
               alias=("in/a", "in/A"))
    yield Case("mv-unicode-case-preserves-peer", "mv café CAFÉ", {"café": "one", "peer": "one"},
               {"CAFÉ": "one", "peer": "one"}, alias=("café", "CAFÉ"))
    yield Case("mv-short-case-preserves-long-name", "mv REPORT~1.TXT report~1.txt",
               {"report live.txt": "one"}, rc=1, alias=("report live.txt", "REPORT~1.TXT"))
    yield Case("mv-backup-is-failed-source", "mv -b out/d~ b/d out",
               {"out/d~": "first", "b/d": "second", "out/d": "old"}, rc=1)
    yield Case("cp-parents-backup-is-earlier-output", "cp --parents -b a/d~ a/d out",
               {"a/d~": "first", "a/d": "second", "out/a/d": "old"},
               {"a/d~": "first", "a/d": "second", "out/a/d": "old", "out/a/d~": "+first"}, rc=1)
    yield Case("different-hardlink-is-safe-as-backup", "cp -b -S .bak src dst",
               {"src": "new", "dst.bak": "new", "dst": "old"},
               {"src": "new", "dst.bak": "old", "dst": "+new"})

    files = {"work/data": "old", "work/data.bak": "prior",
             "history/data": "old", "history/data.bak": "prior"}
    edit = "sed -i.bak s/old/new/ work/data"
    yield Case("sed-locked-previous-with-peer", edit, files, rc=4, lock="work/data.bak")
    yield Case("sed-locked-live-with-peer", edit, files, rc=4, lock="work/data")
    yield Case("sed-rotate-readonly-peer", edit, files,
               {**files, "work/data": "+new", "work/data.bak": "old"}, readonly=("prior",))
    yield Case("sed-edit-two-linked-inputs", "sed -i s/old/new/ work/data history/data",
               files, {**files, "work/data": "+new", "history/data": "++new"})
    yield Case("sed-backup-is-later-input", edit + " ./work/data.bak", files, rc=4)
    yield Case("sed-backup-is-earlier-output", "sed -i.bak s/prior/new/ work/data.bak work/data",
               files, {**files, "work/data.bak": "+new", "work/data.bak.bak": "prior"}, rc=4)
    yield Case("sed-unicode-backup-is-later-input", "sed -ié s/old/new/ d dÉ",
               {"d": "old", "dÉ": "prior"}, rc=4, alias=("dÉ", "dé"))
    yield Case("sed-short-backup-is-later-input", "sed -i~1.TXT s/old/new/ REPORT 'report live.txt'",
               {"REPORT": "old", "report live.txt": "prior"}, rc=4, alias=("report live.txt", "REPORT~1.TXT"))
    yield Case("sed-template-backup-is-later-input", "sed -i'archive/*' s/old/new/ d archive/d",
               {"d": "old", "archive/d": "prior"}, rc=4)
    yield Case("sed-backup-independent-hardlink", "sed -i.bak s/old/new/ a peer",
               {"a": "old", "a.bak": "peer", "peer": "peer"},
               {"a": "+new", "a.bak": "old", "peer": "+peer", "peer.bak": "peer"})

    files = {"data": "old", "input": "new", "data.~1~": "prior", "data.~3~": "prior"}
    yield Case("numbered-gap-locked-highest", "mv --backup=numbered input data", files,
               {"data": "new", "data.~1~": "prior", "data.~3~": "prior", "data.~4~": "old"},
               lock="data.~3~")
    yield Case("simple-unicode-suffix", "cp --backup=simple -S '.存档 ①' input data", files,
               {**files, "data": "+new", "data.存档 ①": "old"})
    yield Case("noclobber-alias", "set -C; printf lost >./DATA", files, rc=1,
               alias=("data", "DATA"))
    yield Case("nfc-nfd-independent", "ln -f input café", {"input": "new", "cafe\u0301": "old"},
               {"input": "new", "cafe\u0301": "old", "café": "new"})


@contextmanager
def deny_delete(path):
    if path is None:
        yield
        return
    kernel = ctypes.WinDLL("kernel32", use_last_error=True)
    create = kernel.CreateFileW
    create.argtypes = [ctypes.c_wchar_p, ctypes.c_uint32, ctypes.c_uint32, ctypes.c_void_p,
                       ctypes.c_uint32, ctypes.c_uint32, ctypes.c_void_p]
    create.restype = ctypes.c_void_p
    kernel.CloseHandle.argtypes = [ctypes.c_void_p]
    # GENERIC_READ, FILE_SHARE_READ | FILE_SHARE_WRITE, OPEN_EXISTING
    handle = create(str(path), 0x80000000, 3, None, 3, 0, None)
    if handle == ctypes.c_void_p(-1).value:
        raise ctypes.WinError(ctypes.get_last_error())
    try:
        yield
    finally:
        if not kernel.CloseHandle(handle):
            raise ctypes.WinError(ctypes.get_last_error())


def payload(label):
    return (label.lstrip("+") + "\n").encode()


def hard_link(source, target):
    try:
        os.link(source, target)
    except OSError as error:
        if error.winerror in (1, 5, 50, 1314):
            raise SkipTest(f"hard links unavailable: {error}") from error
        raise


def prepare(root, case):
    originals = {}
    for name, label in case.before.items():
        path = root / name
        path.parent.mkdir(parents=True, exist_ok=True)
        if label in originals:
            hard_link(originals[label], path)
        else:
            path.write_bytes(payload(label))
            originals[label] = path
    if case.command.startswith("ln "):
        probe = root / "hardlink-probe"
        hard_link(next(iter(originals.values())), probe)
        probe.unlink()
    if case.name == "nfc-nfd-independent" and (root / "café").exists():
        raise SkipTest("filesystem normalizes canonical equivalents")
    if case.name.endswith("-distinct-unicode-outputs") and (root / "a/STRASSE").exists():
        raise SkipTest("filesystem folds ß to SS")
    for label in case.readonly:
        originals[label].chmod(stat.S_IREAD)
    if case.alias:
        a, b = case.alias
        if not (root / b).exists() or not (root / a).samefile(root / b):
            raise SkipTest(f"filesystem does not alias {a!r} and {b!r}")
    ids = {label: path.stat().st_ino for label, path in originals.items()}
    if 0 in ids.values() or len(set(ids.values())) != len(ids):
        raise SkipTest("filesystem does not expose distinct file IDs")
    return ids


def check_tree(root, expected, ids, readonly, before):
    problems = []
    actual = {p.relative_to(root).as_posix(): p for p in root.rglob("*")}
    names = set(expected)
    for name in expected.keys() | before.keys():
        names.update(p.as_posix() for p in Path(name).parents if p != Path("."))
    for name in sorted(names - actual.keys()):
        problems.append(f"missing {name}")
    for name in sorted(actual.keys() - names):
        extra = actual[name]
        content = extra.read_bytes()[:64] if extra.is_file() else None
        problems.append(f"unexpected {name} ({content!r})")
    for name, label in expected.items():
        if name not in actual:
            continue
        path = actual[name]
        info = path.stat()
        data = path.read_bytes()
        if data != payload(label):
            problems.append(f"{name}: {data!r} expected {payload(label)!r}")
        if bool(info.st_file_attributes & stat.FILE_ATTRIBUTE_READONLY) != (label in readonly):
            problems.append(f"{name}: wrong read-only attribute")
        if info.st_ino != ids.setdefault(label, info.st_ino):
            problems.append(f"{name}: wrong file ID for {label}")
        if info.st_nlink != list(expected.values()).count(label):
            problems.append(f"{name}: unexpected link count {info.st_nlink}")
    if len(set(ids.values())) != len(ids):
        problems.append("independent files share an ID")
    return problems


def run(exe, case, row):
    if os.name != "nt":
        raise SkipTest("requires Windows")
    with tempfile.TemporaryDirectory(prefix="agent-ntfs-") as temp:
        root = Path(temp)
        script = case.command
        if case.deep:
            # CreateProcessW can reject a cwd over MAX_PATH. Enter it via the shell.
            child = Path("deep" * 35) / ("tree" * 35)
            root /= child
            try:
                root.mkdir(parents=True)
            except OSError as error:
                if error.winerror == 206:
                    raise SkipTest("long paths unavailable to Python") from error
                raise
            script = f"cd {child.as_posix()} || exit 90\n{script}"
        ids = prepare(root, case)
        errors = check_tree(root, case.before, ids, case.readonly, case.before)
        if errors:
            raise RuntimeError(f"invalid fixture: {errors}")
        env = {k: v for k, v in os.environ.items() if k.upper() in
               {"SYSTEMROOT", "WINDIR", "COMSPEC", "PATHEXT", "OS", "SYSTEMDRIVE"}}
        env.update(TEMP=temp, TMP=temp, TMPDIR=temp, HOME=temp, USERPROFILE=temp,
                   PATH=str(Path(os.environ["SystemRoot"]) / "System32"), LC_ALL="C.UTF-8")
        with deny_delete(root / case.lock if case.lock else None):
            proc = subprocess.run([exe, "-c", script], input=case.answers, cwd=temp,
                                  env=env, capture_output=True, timeout=15)
        row.update(rc=proc.returncode, stderr=proc.stderr.decode("utf-8", "replace"))
        if proc.returncode != case.rc:
            errors.append(f"exit {proc.returncode}, expected {case.rc}")
        errors.extend(check_tree(root, case.before if case.after is None else case.after,
                                 ids, case.readonly, case.before))
        if errors:
            raise AssertionError(", ".join(errors))


def main():
    if hasattr(sys.stdout, "reconfigure"):
        sys.stdout.reconfigure(errors="backslashreplace")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("exe", type=Path)
    parser.add_argument("--json", type=Path)
    args = parser.parse_args()
    exe = args.exe.resolve()
    if not exe.is_file():
        parser.error(f"missing executable: {exe}")
    results = []
    for case in cases():
        row = dict(name=case.name, command=case.command, status="PASS")
        try:
            run(exe, case, row)
        except SkipTest as error:
            row.update(status="SKIP", detail=str(error))
        except Exception as error:
            row.update(status="FAIL", detail=f"{type(error).__name__}: {error}")
        results.append(row)
        print(row["status"], case.name, row.get("detail", ""), flush=True)
    passed, failed, skipped = (sum(r["status"] == s for r in results) for s in ("PASS", "FAIL", "SKIP"))
    print(f"{len(results)} cases, {passed} passed, {failed} failed, {skipped} skipped")
    if args.json:
        report = dict(exe=str(exe), total=len(results), passed=passed, failed=failed,
                      skipped=skipped, results=results)
        args.json.write_text(json.dumps(report, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
    return int(bool(failed))


if __name__ == "__main__":
    raise SystemExit(main())
