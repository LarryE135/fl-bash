#!/usr/bin/env python3
"""flash-sh 题目集生成器。

把 cases_*.py 里登记的题目写成 ../winsuite/cases/<类别>/<题名>.sh（可附 .stdin），
再用本机（Linux）的 GNU bash 5.2 在干净临时目录里逐题运行，生成预期输出 .out 和预期退出码。
@platform windows 的题 Linux 上跑不了，预期输出直接写在登记处（expect=...）。

用法：
  python3 gen.py                 # 生成全部
  python3 gen.py --check         # 只核对题数和元数据，不跑 bash
  python3 gen.py --bash /path/bash

题头格式（每题 .sh 开头几行注释，run.ps1 读这些行）：
  # @category: printf
  # @exit: 0
  # @platform: any            any | windows | linux
  # @refdiff: gitbash: 原因   （可多行；已知参照 shell 差异，对照参照 shell 时不算失败）
  # @timeout: 10              （秒，默认 10）
"""
import json, os, shutil, subprocess, sys, tempfile

HERE = os.path.dirname(os.path.abspath(__file__))
OUT = os.path.normpath(os.path.join(HERE, "..", "winsuite"))
sys.path.insert(0, HERE)

CASES = []
NAMES = set()


def C(cat, name, script, stdin=None, platform="any", refdiff=None, expect=None, timeout=None):
    """登记一题。script 不带题头；expect 只给 windows 题用（(stdout, exit)）。"""
    key = f"{cat}/{name}"
    if key in NAMES:
        raise SystemExit("重复题名: " + key)
    NAMES.add(key)
    if platform == "windows" and expect is None:
        raise SystemExit("windows 题必须给 expect: " + key)
    if isinstance(refdiff, str):
        refdiff = [refdiff]
    CASES.append(dict(cat=cat, name=name, script=script.strip("\n") + "\n", stdin=stdin,
                      platform=platform, refdiff=refdiff or [], expect=expect, timeout=timeout))


# 题目登记（每个模块 import 时调用 C(...)）；作为脚本运行时让 `from gen import C` 指向本模块
sys.modules.setdefault("gen", sys.modules[__name__])
import cases_core      # noqa: E402,F401  语言核心：引号/IFS/展开/数组/printf/read/heredoc/trap/...
import cases_tools     # noqa: E402,F401  工具：awk/sed/grep/find/xargs/大输出/agent 片段
import cases_win       # noqa: E402,F401  Windows：CRLF/路径/PATHEXT/UTF-8 文件名


def header(c, code):
    h = [f"# @category: {c['cat']}", f"# @exit: {code}", f"# @platform: {c['platform']}"]
    for r in c["refdiff"]:
        h.append(f"# @refdiff: {r}")
    if c["timeout"]:
        h.append(f"# @timeout: {c['timeout']}")
    return "\n".join(h) + "\n"


def bash_env(home, tmp, awkdir):
    return {
        "PATH": f"{awkdir}:/usr/local/bin:/usr/bin:/bin",
        "HOME": home, "TMPDIR": tmp, "LC_ALL": "C.UTF-8", "LANG": "C.UTF-8", "TZ": "UTC",
        "TERM": "dumb", "GIT_CONFIG_NOSYSTEM": "1",
    }


def main():
    bash = sys.argv[sys.argv.index("--bash") + 1] if "--bash" in sys.argv else "/bin/bash"
    check_only = "--check" in sys.argv
    ver = subprocess.run([bash, "-c", "echo $BASH_VERSION"], capture_output=True, text=True).stdout.strip()
    if not ver.startswith("5.2"):
        print("警告：参照 bash 不是 5.2：" + ver)
    cats = {}
    for c in CASES:
        cats[c["cat"]] = cats.get(c["cat"], 0) + 1
    print(f"题目 {len(CASES)} 道，{len(cats)} 类")
    for k, v in cats.items():
        print(f"  {k:12s} {v}")
    if check_only:
        return
    cdir = os.path.join(OUT, "cases")
    if os.path.isdir(cdir):
        shutil.rmtree(cdir)
    awkdir = tempfile.mkdtemp(prefix="gen-awk-")
    os.symlink(shutil.which("gawk"), os.path.join(awkdir, "awk"))
    index = []
    for i, c in enumerate(CASES):
        d = os.path.join(cdir, c["cat"])
        os.makedirs(d, exist_ok=True)
        base = os.path.join(d, c["name"])
        if c["stdin"] is not None:
            open(base + ".stdin", "wb").write(c["stdin"].encode("utf-8"))
        if c["platform"] == "windows":
            out, code = c["expect"]
            out = out.encode("utf-8")
        else:
            root = tempfile.mkdtemp(prefix="gen-")
            home, work, tmp = (os.path.join(root, x) for x in ("home", "work", "tmp"))
            for x in (home, work, tmp):
                os.makedirs(x)
            sp = os.path.join(root, "case.sh")
            open(sp, "w", encoding="utf-8", newline="\n").write(header(c, 0) + c["script"])  # 带题头跑，$LINENO 与成品一致
            stdin = open(base + ".stdin", "rb") if c["stdin"] is not None else subprocess.DEVNULL
            try:
                p = subprocess.run([bash, sp], cwd=work, env=bash_env(home, tmp, awkdir), stdin=stdin,
                                   capture_output=True, timeout=c["timeout"] or 30)
                out, code = p.stdout, p.returncode
            except subprocess.TimeoutExpired:
                raise SystemExit("参照 bash 超时: " + c["cat"] + "/" + c["name"])
            shutil.rmtree(root, ignore_errors=True)
        open(base + ".sh", "w", encoding="utf-8", newline="\n").write(header(c, code) + c["script"])
        open(base + ".out", "wb").write(out)
        index.append({"id": f"{c['cat']}/{c['name']}", "category": c["cat"], "platform": c["platform"],
                      "exit": code, "refdiff": c["refdiff"], "bytes": len(out)})
        if (i + 1) % 100 == 0:
            print(f"  已生成 {i + 1}")
    shutil.rmtree(awkdir, ignore_errors=True)
    json.dump({"bash": ver, "total": len(index), "cases": index}, open(os.path.join(OUT, "cases", "index.json"), "w"),
              ensure_ascii=False, indent=0)
    print(f"完成：{len(index)} 道题写入 {cdir}（参照 bash {ver}）")


if __name__ == "__main__":
    main()
