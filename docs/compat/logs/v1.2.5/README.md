# fl-bash v1.2.5 测试报告

2026-12-29 · [发布文件](https://github.com/LarryE135/fl-bash/releases/tag/v1.2.5) · [被测提交 86c7791](https://github.com/LarryE135/fl-bash/commit/86c7791853a377e7a5d03117dc9c197fb555235b) · [发布提交的 CI](https://github.com/LarryE135/fl-bash/actions/runs/52505968064) · [跨设备续测指南](../../README.md)

在同一台 Windows x64 机器上对照 `v1.2.4`，两组 `compat-edge` 都没有新增行为差异，`grep/max-adjacent` 恢复一致。[第七轮反馈](https://github.com/LarryE135/fl-bash/issues/31) 中两端参照一致的 3,199 项全部匹配。后续可先查 **6 项回车处理分歧**，再看 Git Bash 对照中仍有输出差异的 **2 个用例**。这些数字来自不同套件，各套件分别统计。

| 排查目标 | 打开的文件 | 能查到什么 |
| --- | --- | --- |
| 核对版本、MCP 或静态检查 | [本机测试摘要与日志摘录](suite-runs.log) | 构建选项、六个发布文件的校验值、Rust、NTFS、协议和 MCP 结果 |
| 检查新版本有没有回归 | [默认基线](compat-edge-all-diffs.json) · [关闭进程内加速](compat-edge-noinproc-diffs.json) | 每个 ID 的分类、各模式的差异类型，以及差异用例的脚本和两端输出 |
| 检索第七轮某个场景 | [3,322 条记录](round7-cases.csv) · [123 条参照分歧](round7-splits.json) | 按 ID 找到版本变化、参照端、退出码、结果摘要，分歧用例另有输入和输出 |
| 排查平台差异 | [Linux CI](ci-linux.log) · [Windows CI](ci-windows.log) · [四次 conformance 对照](conformance-diffs.json) | 测试名、环境版本、告警、失败项和两端输出 |
| 追查性能变化 | [测量方法与汇总](performance.md) · [1,387 对耗时](performance-samples.csv) | 每轮的相邻样本、中位数、P95、宽目录复测和预热静态检查 |

## 第七轮的 3,322 个场景

以第七轮记录的 Git Bash 和 WSL 输出为参照的场景有 2,696 个，使用 Linux 和 Windows 两版官方 jq 的场景有 626 个。`-c`、脚本文件、关闭进程内加速、预热执行和正式版 MCP 各跑一次，共 16,610 次执行。按 ID 核对时，五个入口的结果和分类全部一致。下表每个场景只计一次，同一缺陷可对应多个场景。

| CSV 的 group | 场景 | 保持一致 | 本版修复 | 两端参照分歧 |
| --- | ---: | ---: | ---: | ---: |
| `c2` | 357 | 340 | 15 | 2 |
| `c3` | 418 | 400 | 14 | 4 |
| `calendar` | 228 | 222 | 6 | 0 |
| `case` | 210 | 142 | 32 | 36 |
| `compare` | 464 | 460 | 4 | 0 |
| `jsonbytes` | 176 | 80 | 66 | 30 |
| `jsonref` | 450 | 438 | 10 | 2 |
| `listing` | 317 | 252 | 58 | 7 |
| `parts` | 438 | 396 | 0 | 42 |
| `totals` | 264 | 126 | 138 | 0 |
| **合计** | **3,322** | **2,856** | **343** | **123** |

- `original_status` 是反馈中的分类。`result` 中 `same` 表示两版均匹配两端，`fixed` 表示新版恢复匹配。`split-same` 表示参照有分歧且两版结果相同（122 项）。唯一的 `split-git` 是 `r7-findfmt/width-utf8`，新版与 Git Bash 一致，两个参照对 `%04s` 分别补零和补空格。日志里这项记为 `split-ref`。
- `refs_matching_v125` 直接给出与新版一致的参照。123 个分歧中，82 个匹配 Git Bash，6 个匹配 WSL，16 个匹配 Windows jq，13 个匹配 Linux jq，另有 6 个与两端均不同。已用从 GitHub 下载的 EXE 按 [分歧记录](round7-splits.json) 独立重放，123 个都复现了归档中的新版结果。
- `rc_*` 是退出码，`diagnostic_*` 的 0 和 1 表示 stderr 为空或非空。`*_signature_sha256` 对包含 `stdout`、`rc`、`stderr`（布尔值）和 `outputs` 的结果对象计算摘要。序列化方式为 Python 的 `json.dumps(result, ensure_ascii=False, sort_keys=True, separators=(',', ':')).encode('utf-8')`。输入文件和硬链接关系另行核对。分歧 JSON 仅在两版结果有变化时单列旧版结果。
- 第七轮原始 `cases.jsonl` 的 SHA-256 为 `0b2f1fa64930871894dbe8c0b80a8e29ef2f5dc18d1df31f2f4a6fa53bef4b7a`。CSV 可用于匹配手头的原始数据。此目录只收录分歧场景的输入，完整重跑 3,322 项仍需原始反馈包。仓库内的 [Rust 回归测试](../../../../tests/round7.rs) 可单独运行。

### 优先排查的 6 项

这六项位于 [分歧记录](round7-splits.json) 开头，`matches` 均为 `none`。两版行为相同。先比较文件字节，避免终端或编辑器转换换行。

| 用例 | 参照差别 | v1.2.5 的表现 |
| --- | --- | --- |
| `r7-c3-grep-exact/` 下的 `crlf-lines`、`crlf-bytes`、`crlf-reject` | `grep -x` 匹配 `key\r\n` 时，Git Bash 忽略 CR 并输出 LF，WSL 将 CR 视作行内字符 | 选中的行与 Git Bash 相同，输出保留原行的 CR |
| `r7-rawlines/` 下的 `lines-path-tail`、`len-path-tail`、`stream-path-tail` | `jq -R` 从文件读取 `a\r\nb\r` 时，Windows jq 仅移除 CRLF 中的 CR，Linux jq 保留两个 CR | 两个 CR 都被移除，最后一行长度为 1 |

在仓库根目录打开 PowerShell，筛选这六个场景并查看其中一条的输入、参照和实测结果。

```powershell
$archive = 'docs/compat/logs/v1.2.5'
Import-Csv "$archive/round7-cases.csv" | Where-Object refs_matching_v125 -eq 'none' | Select-Object id,result,rc_v125
$cases = Get-Content -Raw -Encoding utf8 "$archive/round7-splits.json" | ConvertFrom-Json
$cases | Where-Object id -eq 'r7-rawlines/lines-path-tail' | ConvertTo-Json -Depth 10
```

下面的示例在临时目录里重建 `jq` 文件用例，直接打印输出字节。将下载的 `flash-sh.exe` 放在仓库根目录，或把路径改为要测的构建。

```powershell
$exe = (Resolve-Path ./flash-sh.exe).Path
@'
import os, pathlib, subprocess, sys, tempfile
with tempfile.TemporaryDirectory() as work:
    root = pathlib.Path(work)
    (root / "data").write_bytes(b"a\r\nb\r")
    env = dict(os.environ, FLASH_SH_JQ="builtin", LC_ALL="C.UTF-8", TZ="UTC")
    subprocess.run([sys.argv[1], "-c", "jq -Rc . data >result"], cwd=work, env=env, check=True)
    print((root / "result").read_bytes())
'@ | python -X utf8 - $exe
```

`v1.2.5` 应输出 `b'"a"\n"b"\n'`。对多行文本或带 NUL 的用例可从 `input_files` 按 UTF-8 写入原字节。`{"dir": true}` 表示目录。每条用例使用独立的空目录，检查脚本后再运行。

## 边界差分与回归判定

Git for Windows Bash `5.3.20(1)-release`，`C.UTF-8`，UTC。下载版与发布前测试的 EXE 校验值一致。重新跑完 2,680 次比较后，逐模式的差异清单也一致。

| 测试范围 | ID 数 | 完全一致 | 仅 stderr 文本不同 | 仅 stderr 有无不同 | 行为不同 |
| --- | ---: | ---: | ---: | ---: | ---: |
| 默认，按 ID 取最严重差异 | 908 | 875 | 31 | 0 | 2 |
| `-c` 关闭进程内加速 | 886 | 859 | 25 | 0 | 2 |

默认套件包括文件、`-c`、预热各 886 次和 CLI 22 次。其中 2,594 次完全一致，81 次仅诊断文本不同，5 次标准输出不同。5 次集中在两个 ID。

- `words/unicode` 在文件、`-c` 和预热入口都不同。`a中🌲é` 在 flash-sh 中计为 4 个字符，Git Bash 计为 5，截取时产生不完整的 UTF-8。基线以 `hex` 保存这段字节。
- `reader/read-N-backslash` 在文件入口一致。`-c` 和预热下，Git Bash 对照输出为 `0:<anb>\nc\d`，flash-sh 为 `0:<abc>\n\d`。复查时请保留脚本中的连续反斜杠，分别测试三个入口。

### 在 Windows 上与新构建比较

需要 Python 3.10+ 和 Git for Windows。在仓库根目录执行。非默认安装路径可为 [运行器](../../../../tests/compat-edge/run.py) 增加 `--ref` 指定参照 Bash。

```powershell
$exe = (Resolve-Path ./flash-sh.exe).Path
$archive = 'docs/compat/logs/v1.2.5'
New-Item -ItemType Directory -Force target | Out-Null
python -X utf8 tests/compat-edge/run.py $exe --suite all --json target/edge-new.json
python -X utf8 tests/compat-edge/diff_baseline.py "$archive/compat-edge-all-diffs.json" target/edge-new.json

python -X utf8 tests/compat-edge/run.py $exe --suite all --modes c --no-inproc --json target/edge-new-noinproc.json
python -X utf8 tests/compat-edge/diff_baseline.py "$archive/compat-edge-noinproc-diffs.json" target/edge-new-noinproc.json

python -X utf8 tests/compat-edge/run.py $exe --suite all --only reader/read-N-backslash --modes file c standby --json target/edge-one.json
```

运行器遇到上述已知行为差异也会返回 1。确认 JSON 已生成，再用 [比较脚本](../../../../tests/compat-edge/diff_baseline.py) 查看 `[REGRESSIONS]`。脚本按共同 ID 的差异等级判定回归，升级到诊断有无差异或行为差异时返回 1。新增、缺失的 ID 和同等级下的模式变化需另查，具体字节可对照基线的 `diffs`。保留新运行的原始 JSON 便于追踪同等级下的输出变化。

## 平台和协议

| 环境 | Rust 测试 | conformance 文件模式 | 复查线索 |
| --- | ---: | ---: | --- |
| Linux CI | 228/228 | 490/490 | 另有进程测试 17/17，编译告警见日志 |
| Windows CI | 253/253 | 482/490 | 2 项校验和输出标记、4 项算术诊断路径、2 项 `umask` |
| 本机 Windows GNU | 253/253 | 480/490 | 在 CI 的 8 项之外还有 `p4-defer-applets-consume-rest` 和 `umask-cmdsubst-pipeline` |
| 本机 WSL musl 调试构建 | 169/169 集成 | 487/490 | 2 项算术诊断前缀和 `p5-cmp-basic` 的文件名引号 |

- [conformance](../../../../tests/conformance/run.py) 比较退出码与标准输出。Windows CI 中的四项算术诊断在统一两端的临时脚本路径后结果一致，[差异清单](conformance-diffs.json) 仍保留原判定。CI 中 `stderr_head` 仅为开头摘录。各环境的参照工具、文件权限和构建不同，应在相同环境中跟踪变化。
- Windows 正式版黑盒测试 188 项与 253 项 Rust 测试中的集成用例重叠。内置 jq 181/181，Windows 平台 30/30，作业控制 35/35。本机 NTFS 定向检查的原生符号链接创建受权限限制。
- [预热协议](../../../standby.md) 的执行检查 `FSH1` 通过 5/5。静态检查 `FSC1` 在两种模式下各测 917 个脚本，1,834 次与旧版 CLI 的 JSON、退出码和 stderr 全部一致。[#25](https://github.com/LarryE135/fl-bash/issues/25) 另测 7 项允许、6 项拒绝，`workspace-write` 仍不支持，退出码为 2。解压后 MCP 自测 38/38，标准输入输出调用 13/13。
- 从源代码运行 `cargo test --release --locked --test round7 --test standby_check` 可聚焦第七轮和 [静态检查测试](../../../../tests/standby_check.rs)。这个命令使用 Cargo 构建的程序。

归档保留测试名称、校验值、可复查的差异和必要的环境信息。日志经过筛选，已移除本机绝对路径、临时标识和安装过程。发布二进制、完整反馈附件和未经筛选的终端输出未收入此目录。
