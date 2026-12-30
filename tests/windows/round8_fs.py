#!/usr/bin/env python3
"""Windows NTFS regressions. Run round8_fs.py EXE [--alt-vol-tmp D:/TEMP]."""

import argparse
import ctypes
import os
from pathlib import Path
import stat
import subprocess
import tempfile
import unittest
from contextlib import contextmanager


def junction(link, target):
    subprocess.run(["cmd", "/d", "/c", "mklink", "/J", str(link), str(target)],
                   check=True, capture_output=True, timeout=10)


@contextmanager
def exclusive(path):
    kernel = ctypes.WinDLL("kernel32", use_last_error=True)
    create = kernel.CreateFileW
    create.argtypes = [ctypes.c_wchar_p, ctypes.c_uint32, ctypes.c_uint32, ctypes.c_void_p,
                       ctypes.c_uint32, ctypes.c_uint32, ctypes.c_void_p]
    create.restype = ctypes.c_void_p
    kernel.CloseHandle.argtypes = [ctypes.c_void_p]
    handle = create(str(path), 0x80000000, 0, None, 3, 0, None)
    if handle == ctypes.c_void_p(-1).value:
        raise ctypes.WinError(ctypes.get_last_error())
    try:
        yield
    finally:
        kernel.CloseHandle(handle)


@unittest.skipUnless(os.name == "nt", "Windows only")
class WindowsFS(unittest.TestCase):
    def private_dir(self, parent=None):
        t = tempfile.TemporaryDirectory(prefix="round8-fs-", dir=parent)
        self.addCleanup(t.cleanup)
        return Path(t.name)

    def setUp(self):
        self.root = self.private_dir()
        self.drive = self.root.drive.lower()

    def other_volume(self):
        if not self.alt:
            self.skipTest("set --alt-vol-tmp for cross-volume tests")
        other = self.private_dir(self.alt)
        if other.stat().st_dev == self.root.stat().st_dev:
            self.skipTest("temporary directories are on the same volume")
        return other

    def shell(self, command, rc=0, answers=b"", **extra):
        env = {k: v for k, v in os.environ.items() if k.upper() in
               {"SYSTEMROOT", "WINDIR", "COMSPEC", "PATHEXT", "OS", "SYSTEMDRIVE"}}
        temp = str(self.root)
        env.update(TEMP=temp, TMP=temp, TMPDIR=temp, HOME=temp, USERPROFILE=temp,
                   PATH=str(Path(os.environ["SystemRoot"]) / "System32"), LC_ALL="C.UTF-8")
        env.update(extra)
        p = subprocess.run([self.exe, "-c", command], input=answers, cwd=temp,
                           env=env, capture_output=True, timeout=12)
        self.assertEqual(p.returncode, rc, (command, p.stdout, p.stderr))
        return p

    def test_directory_case_and_dot_guards(self):
        for name, command in [("sub", "mv sub// SUB/"), ("café", "mv -T 'café\\' CAFÉ"),
                              ("дом", "mv --strip-trailing-slashes ./дом/ ДОМ")]:
            with self.subTest(command=command):
                d = self.root / name
                d.mkdir()
                (d / "key").write_bytes(b"data")
                ino = d.stat().st_ino
                self.shell(command)
                self.assertIn(name.upper(), os.listdir(self.root))
                self.assertEqual(d.stat().st_ino, ino)
                self.assertEqual((d / "key").read_bytes(), b"data")
        self.shell("mv SUB/. sub", 1)
        self.assertIn("SUB", os.listdir(self.root))
        self.shell("mkdir src dst && touch src/a dst/b && mv -Tb src/ dst/")
        self.assertEqual(os.listdir(self.root / "dst"), ["a"])
        self.assertEqual(os.listdir(self.root / "dst~"), ["b"])

    def test_junction_case_and_self_move(self):
        real = self.root / "real"
        real.mkdir()
        (real / "key").write_bytes(b"keep")
        j = self.root / "junc"
        junction(j, real)
        ino = j.lstat().st_ino
        for cmd, spelling in [("mv junc/ JUNC", "JUNC"), ("mv -T JUNC/ Junc/", "Junc")]:
            self.shell(cmd)
            self.assertIn(spelling, os.listdir(self.root))
            self.assertEqual(j.lstat().st_ino, ino)
            self.assertTrue(os.path.samefile(j, real))
        for cmd in ["mv Junc/ Junc", "mv -t Junc Junc", "mv Junc real", "rmdir Junc", "rmdir Junc/"]:
            self.shell(cmd, 1)
            self.assertEqual(os.listdir(real), ["key"])
            self.assertEqual((real / "key").read_bytes(), b"keep")
            self.assertEqual(j.lstat().st_ino, ino)

    def test_file_overwrite_policy_and_alias(self):
        f = self.root / "longfilename_alpha.txt"
        f.write_bytes(b"keep")
        for flags, rc in [("-n", 0), ("-i", 1), ("--update=none-fail", 1)]:
            self.shell(f"mv {flags} {f.name} {f.name.upper()}", rc, b"n\n")
            self.assertEqual(os.listdir(self.root), [f.name])
        buf = ctypes.create_unicode_buffer(32768)
        if ctypes.windll.kernel32.GetShortPathNameW(str(f), buf, len(buf)):
            short = Path(buf.value).name
            if short.lower() != f.name:
                self.shell(f"mv -b {f.name} {short}", 1)
                self.shell(f"mv {short} {f.name.upper()}")
                self.assertEqual(os.listdir(self.root), [f.name.upper()])
        self.assertEqual(f.read_bytes(), b"keep")

    def test_drive_relative_after_cd(self):
        d = self.drive
        (self.root / "sub" / "next").mkdir(parents=True)
        (self.root / "parent").mkdir()
        (self.root / "keep").write_bytes(b"parent")
        (self.root / "sub" / "keep").write_bytes(b"child")
        for mode in ("0", "1"):
            out = self.shell(f"cd sub && cat {d}keep && cd {d}next && pwd && cygpath -au {d}file",
                             FLASH_SH_NO_INPROC=mode).stdout.replace(b"\\", b"/")
            self.assertIn(b"child", out)
            self.assertTrue(out.endswith(b"/sub/next/file\n"), out)
        self.shell(f"cd sub && cd {d}parent", 1)
        self.shell(f"cd sub && printf ok > {d}out && rm {d}keep")
        self.assertEqual((self.root / "sub" / "out").read_bytes(), b"ok")
        self.assertFalse((self.root / "out").exists())
        self.assertEqual((self.root / "keep").read_bytes(), b"parent")
        self.shell(f"cd sub && mktemp {d}child.XXXXXX")
        self.assertEqual(len(list((self.root / "sub").glob("child.*"))), 1)
        self.assertFalse(list(self.root.glob("child.*")))
        self.shell(f"cd sub && rm -rf {d}.", 1)
        self.assertTrue((self.root / "sub" / "next").is_dir())
        other = "z:" if d != "z:" else "y:"
        for cmd in ["realpath -m", "cygpath -au", "mktemp -u", "cd"]:
            p = self.shell(f"{cmd} {other}test.XXXXX", 1)
            self.assertEqual(p.stdout, b"")
            self.assertNotIn(b"\0", p.stderr)

    def test_failed_prefix_and_exact_names(self):
        (self.root / "key").write_bytes(b"keep")
        for command, rc in [("cat missing/../key", 1), ("sed '' missing/../key", 2),
                            ("sed -i s/k/z/ missing/../key", 2), ("mv key missing/../lost", 1)]:
            p = self.shell(command, rc)
            self.assertNotIn(b"\0", p.stderr)
            self.assertNotIn(b"WinAPI", p.stderr)
        self.assertEqual((self.root / "key").read_bytes(), b"keep")
        self.shell("mkdir 'a ' && (cd -P 'a ' && touch key) && realpath -e 'a /key' && rm -r 'a '")
        self.shell("mktemp --suffix=. t.XXXXXX >name && rm \"$(cat name)\"")
        self.assertEqual(set(os.listdir(self.root)), {"key", "name"})

    def test_exported_temp_is_scoped(self):
        for name in ("TEMP", "TMP", "TMPDIR"):
            with self.subTest(name=name):
                (self.root / name).mkdir()
                script = (f'export {name}="$PWD/{name}"; printf outer >/tmp/value; '
                          'cat /tmp/value | tr a-z A-Z; '
                          '(export TMPDIR="$PWD"; printf inner >/tmp/value); '
                          'cat /tmp/value; mktemp')
                p = self.shell(script)
                self.assertTrue(p.stdout.startswith(b"OUTERouter"), p.stdout)
                self.assertEqual((self.root / "value").read_bytes(), b"inner")
                self.assertEqual((self.root / name / "value").read_bytes(), b"outer")
                self.assertEqual(len(os.listdir(self.root / name)), 2)
        self.shell("mkdir d && export TMPDIR=/tmp/d && (echo nested >/tmp/k && cat /tmp/k)")
        self.assertEqual((self.root / "d/k").read_bytes(), b"nested\n")

    def test_unicode_backups_and_parents(self):
        self.shell("echo old > café; echo kept > CAFÉ.~1~; echo new > src; cp -b src café")
        self.assertEqual((self.root / "café.~2~").read_bytes(), b"old\n")
        self.assertEqual((self.root / "CAFÉ.~1~").read_bytes(), b"kept\n")
        p = self.shell("mkdir a b out; echo one > a/x; echo two > b/x; cp --parents -b a/x ./a/X b/x out")
        self.assertIn(b"specified more than once", p.stderr)
        self.assertEqual(os.listdir(self.root / "out/a"), ["x"])
        self.assertEqual((self.root / "out/b/x").read_bytes(), b"two\n")

    def test_list_cycle_and_sibling_aliases(self):
        root = self.root / "tree"
        target = root / "target"
        target.mkdir(parents=True)
        (target / "key").write_bytes(b"data")
        junction(root / "one", target)
        junction(root / "two", target)
        junction(target / "loop", root)
        p = self.shell("ls -LR tree", 2)
        self.assertIn(b"already-listed", p.stderr)
        self.assertEqual(p.stdout.splitlines().count(b"key"), 3)
        self.assertNotIn(b"/loop/", p.stdout + p.stderr)
        p = self.shell("ls -R --group-directories-first tree")
        self.assertEqual(p.stdout.splitlines().count(b"key"), 1)

    def test_file_metadata_and_stdout(self):
        self.shell("touch -d @1234567890 - > f && ln f peer && test -c ./nul")
        self.assertFalse((self.root / "-").exists())
        self.assertEqual(int((self.root / "f").stat().st_mtime), 1234567890)
        self.assertEqual(self.shell("ls -l f").stdout.split()[1], b"2")
        lines = self.shell("ls -is f peer").stdout.splitlines()
        self.assertEqual(lines[0].split()[:2], lines[1].split()[:2])
        self.assertEqual(int(lines[0].split()[0]), (self.root / "f").stat().st_ino)
        self.shell("du -d 1 -s", 1)

    def test_cross_volume_failure_preserves_destinations(self):
        other = self.other_volume()
        tree = self.root / "src"
        ro = tree / "aaa_readonly"
        ro.mkdir(parents=True)
        (ro / "child").write_bytes(b"part")
        ro.chmod(stat.S_IREAD)
        locked = tree / "zzz_locked"
        locked.write_bytes(b"locked")
        for backup in (False, True):
            with self.subTest(backup=backup):
                dst = other / ("precious" if backup else "empty")
                dst.mkdir()
                if backup:
                    (dst / "gold").write_bytes(b"gold")
                    old = other / "precious~"
                    old.mkdir()
                    old_inode = old.stat().st_ino
                inode = dst.stat().st_ino
                before = set(os.listdir(other))
                with exclusive(locked):
                    r = self.shell(f"mv {'-b' if backup else ''} -T src '{dst.as_posix()}'", 1)
                self.assertIn(b"mv:", r.stderr)
                self.assertIn(b"zzz_locked", r.stderr)
                self.assertNotIn(b"cp:", r.stderr)
                self.assertEqual(set(os.listdir(other)), before)
                self.assertEqual(dst.stat().st_ino, inode)
                self.assertEqual(os.listdir(dst), ["gold"] if backup else [])
                if backup:
                    self.assertEqual((dst / "gold").read_bytes(), b"gold")
                    self.assertEqual(old.stat().st_ino, old_inode)
                    self.assertEqual(os.listdir(old), [])
                self.assertEqual((ro / "child").read_bytes(), b"part")
                self.assertEqual(locked.read_bytes(), b"locked")

    def test_cross_volume_junction_success(self):
        other = self.other_volume()
        src, real = self.root / "src", self.root / "real"
        src.mkdir()
        real.mkdir()
        (real / "keep").write_bytes(b"safe")
        junction(src / "j", real)
        tag = (src / "j").lstat().st_reparse_tag
        self.shell("cp -a src/j copy")
        self.assertEqual((self.root / "copy").lstat().st_reparse_tag, tag)
        dst = other / "empty"
        dst.mkdir()
        dst.chmod(stat.S_IREAD)
        self.shell(f"mv -T src '{dst.as_posix()}'")
        self.assertEqual(os.listdir(other), ["empty"])
        self.assertEqual((dst / "j").lstat().st_reparse_tag, tag)
        self.assertTrue(os.path.samefile(dst / "j", real))
        self.assertFalse(src.exists())
        self.shell(f"rm -rf '{dst.as_posix()}' copy")
        self.assertEqual((real / "keep").read_bytes(), b"safe")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("exe", type=Path)
    parser.add_argument("--alt-vol-tmp", type=Path, default=os.environ.get("FL_BASH_ALT_VOL_TMP"))
    args = parser.parse_args()
    WindowsFS.exe = args.exe.resolve(strict=True)
    WindowsFS.alt = args.alt_vol_tmp
    unittest.main(argv=[__file__], verbosity=2)
