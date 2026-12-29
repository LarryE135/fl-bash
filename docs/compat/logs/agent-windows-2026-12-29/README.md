# Windows Agent 专项测试 · 2026-12-29

对照 [v1.2.5 发布文件](https://github.com/LarryE135/fl-bash/releases/tag/v1.2.5) 与本地引擎提交 `99817b9`。两者都显示 `1.2.5`，请按下方 SHA-256 区分。测试使用临时目录，未改动客户端配置。

**正式版有备份覆盖输入的风险。** 在不区分大小写的 NTFS 上，若 `dÉ` 和 `dé` 是同一目录项，`mv -b -S é dÉ d` 会把源当作旧备份，返回 0 后新内容丢失。另一个可跨平台触发的例子是 `mv -b a/d~ b/d out`，已有的 `out/d` 会被备份到刚移入的 `out/d~`。复现请用下方测试程序，避免直接操作真实文件。仍用 v1.2.5 时，避免让备份名与任何输入或同批目标重叠，尤其要排除通配符选中的旧备份。

## 结果

新增 364 个用例，按入口展开为每版 677 次检查。候选版与预期完全一致 661 次，另外 16 次符合已记录的 CRLF 行为。两版都没有跳过。按套件和用例 ID 去重，原先失败的 99 个场景全部通过，未出现由通过转为失败的场景。同一个问题可能覆盖多个命令、输入和入口。

| 套件 | 用例 | 每版检查 | v1.2.5 失败 | 候选失败 | 两版各自保留的 CRLF 差异 |
| --- | ---: | ---: | ---: | ---: | ---: |
| [参数、管道和脚本](../../../../tests/compat-edge/agent-shell.txt) | 64 | 256 | 0 | 0 | 0 |
| [行尾与模式文件](../../../../tests/compat-edge/agent-lines.txt) | 28 | 112 | 48 | 0 | 16 |
| [内置 jq 原始文本](../../../../tests/jq/edge.md) | 160 | 160 | 40 | 0 | 0 |
| [NTFS 文件保护](../../../../tests/windows/agent_ntfs.py) | 75 | 75 | 42 | 0 | 0 |
| [独立 MCP](../../../../tests/windows/agent_mcp.mjs) | 37 | 74 | 10 | 0 | 0 |
| 合计 | 364 | 677 | 140 | 0 | 16 |

- [逐项结果](windows.csv) 按套件、用例和模式记录两版实测。Shell 差分保留 `rc`、`out`、`files` 等原始差异字段，`+` 表示同一次有多项差异。文件模式、`-c`、预热和 `-c` 关闭进程内优化各测一次。
- [42 个文件保护失败用例](ntfs-failures.json) 给出命令、旧版异常、两边退出码和候选版诊断。旧版有 29 次返回成功，9 次虽返回预期错误码，磁盘上的内容或文件身份仍不对。另 4 次拒绝了有效操作。测试核对实际拼写、字节、文件 ID、链接数、只读属性及多余文件。长路径、8.3、大小写映射和硬链接前提不成立时，会明确标记 `SKIP`。
- [4 条换行分歧](crlf.json) 保留了脚本、候选版、Git Bash 和 WSL 的逐字节结果。Windows 默认 `grep -x` 匹配 CRLF 行时忽略 CR，写出整行时保留原换行。三条 `grep` 检查与 Git Bash 选中相同的行，行号和字节偏移一致。另一条 `sed -i.bak` 检查保留编辑后文件的 CRLF。Git Bash 在这些输出中写 LF。四条各有四种执行模式。
- [计时样本](performance.csv) 包含 112 对交替运行的原始毫秒数。见下方测量说明。

## 修复边界

- `cp`、`mv` 和 `ln` 使用 NTFS 实际目录项识别大小写变体和 8.3 短名，区分独立硬链接和 `straße`、`STRASSE` 等不同名称。测试覆盖深目录、只读文件、拒绝删除共享、交互输入结束和编号备份。
- 遇到会覆盖输入或此前输出的备份时，以上三个命令拒绝当前操作并以 1 报错，后续独立操作仍可继续。`sed -i` 的备份若会覆盖同一命令的其他输入则以 4 停止。已经成功的操作保留。Git Bash 在部分冲突中也会丢失数据，因此这些测试按文件应保留的内容和身份判定。检查覆盖同一次调用的显式操作数，不提供并发事务保证。
- `grep` 只在实际读到 LF 时把前面的 CR 当成行尾。独立 CR 参与匹配，包括 `-f` 模式文件、`-xq`、高亮和大文件计数。Windows 内置 `jq -R` 从文件读取 `a\r\nb\r` 时，两行长度为 1 和 2，标准输入仍为 2 和 2。原始文本套件对 10 种字节序列、8 个过滤器、2 种输入方式逐一对照，未覆盖整文件 `-Rs`。
- MCP 在默认预热和 `FL_BASH_NO_STANDBY=1` 下各测 37 项。通过 stdio 检查并发目录隔离、原生子进程参数和退出码、取消与超时、UTF-8 截断、双流溢出文件及退出清理。五个旧版失败场景为 Unicode 备份、备份覆盖先前输出、原地编辑通配符、未写完的构建标记和 jq 文件输入。另用内置候选引擎的隔离包重复验证 74 项，包内 38 项自测全部通过。适配层沿用发布包。

## 复测

在仓库根目录使用 PowerShell、Python 3.10+ 和 Git for Windows。可以把 `$exe` 换成独立 EXE 的完整路径。运行器只在临时目录中创建和改动测试文件。生成的 JSON 位于 `--out` 目录。

```powershell
cargo build --release --locked
$exe = 'target/release/flash-sh.exe'
python -X utf8 tests/windows/agent_check.py $exe --out target/agent-checks
Get-Content -Raw target/agent-checks/summary.json | ConvertFrom-Json
```

[统一入口](../../../../tests/windows/agent_check.py) 默认运行 Windows CI 的 443 次文件和命令检查。用下列命令加上官方 Windows jq 1.8.2 和解压后的 [MCP v1.2.5](https://github.com/LarryE135/fl-bash/releases/download/v1.2.5/fl-bash-mcp-1.2.5-win32-x64.zip) 可复测全部 677 次。示例假定两个文件已放在 `target/tools`，MCP 需要 Node.js 22.15+。无需向客户端注册服务。可单独传任意一个可选参数。

```powershell
$jq = 'target/tools/jq-windows-amd64.exe'
$mcp = 'target/tools/fl-bash-mcp-1.2.5'
python -X utf8 tests/windows/agent_check.py $exe --jq $jq --mcp $mcp --out target/agent-full
# 只复测发布包自身时，省略 --exe 即可使用包内引擎
node tests/windows/agent_mcp.mjs $mcp --json target/bundled.json
```

驱动程序只对通过断言的结果记 `PASS`。原始 [compat-edge](../../../../tests/compat-edge/README.md) 对照会显示所有差异，可能返回 1。统一入口读取原始 JSON，只有脚本、退出码、双流和两端文件内容均与归档相符的差异才计为 `CRLF`。其他失败进入 `summary.json` 的 `failures` 数组，并使统一入口返回 1。检查 `skipped` 可识别文件系统未提供的能力。未提供可选参数的套件不会计入总数。若直接用未改动的发布包执行上面的最后一条命令，本机复现了 10 次失败。

```powershell
$here = 'docs/compat/logs/agent-windows-2026-12-29'
$rows = Import-Csv "$here/windows.csv"
$rows | Where-Object { $_.'v1.2.5' -ne 'pass' -and $_.candidate -eq 'pass' } | Group-Object suite
$rows | Where-Object candidate -ne 'pass' | Group-Object id
Get-Content -Raw -Encoding utf8 "$here/ntfs-failures.json" | ConvertFrom-Json | Where-Object rc_v125 -eq 0
```

## 历史回归

- 与 [v1.2.5 两份基线](../v1.2.5/README.md) 按 ID 和模式比较。908 个原用例共 2,680 次，关闭进程内优化另有 886 次，差异字段全部未变。原有 `words/unicode` 和 `reader/read-N-backslash` 在 Git Bash 下仍有差异，在 WSL 的文件、`-c` 和预热入口均与 Bash 一致。
- [第七轮记录](../v1.2.5/round7-cases.csv) 共 3,322 项。五个入口为文件、`-c`、关闭进程内优化、预热和独立 MCP。16,610 次执行按 ID 比较退出码、stdout、stderr 是否为空、输出文件及分类，五份结果一致。所有 3,199 项稳定参照都匹配，其中包括此前修复的 343 项。123 项参照分歧中，仅 `r7-rawlines/` 的 `len-path-tail`、`lines-path-tail` 和 `stream-path-tail` 相对发布版改变，均匹配 Windows jq。完整重放需要原始反馈包。本目录不包含该附件。
- 第七轮批量 MCP 回放只在隔离的合成数据目录内关闭确认交互。新增的 74 项 MCP 检查使用默认审批设置。两组独立计数。
- Windows Rust 测试 257/257，对发行参数构建的 EXE 单独执行 192 项集成测试，后者与前者重叠。Windows 原生环境测试 30/30，作业和管道测试 35/35。中断测试只追踪临时工作区内子进程持有的文件句柄。
- 把 `TEMP` 和 `TMP` 设到含中文、空格、方括号和 `&` 的路径后，独立重建的程序复测通过 30 项 Windows、75 项文件保护和 74 项 MCP 检查。原路径测试按空格拆分目录，且会误读 Python 子进程的本地编码，现已改成逐行读取并指定 UTF-8。首次 MCP 复测结束时，测试目录删除报过一次 `EPERM`。清理现在最多重试 5 次，服务退出和溢出文件清理仍在重试之前检查。
- WSL musl 调试构建通过 173 项集成测试、276 次新增 Bash 对照、160 次 jq 原始文本对照。Windows 和 WSL 各通过 181 项内置 jq 预期值测试。WSL 仅用于复核。
- [文件模式 conformance](../../../../tests/conformance/run.py) 同机复测为 Windows 480/490、WSL 487/490，失败用例的名称与 [v1.2.5 本地记录](../v1.2.5/conformance-diffs.json) 完全相同。Windows 的 `p4-defer-applets-consume-rest` 在 Git Bash 端原先找不到 jq。单独加入 Windows jq 后只差 CRLF，给参照端加 `-b` 后退出码和 stdout 一致。保留原始 480/490 口径。

## 同机小文件计时

每对在两个新建的 NTFS 临时目录中运行同一条命令，轮换先后顺序。输入为每个文件 3 字节，普通复制使用空目标目录，带 `-b` 的目标已有同名文件。计时包括启动、命令执行和退出，创建夹具及核对全部输出字节在计时之外。每组前两列时间为各版中位数。最后两列分别给出中位数之比的变化和每对相对变化的中位数。负值表示耗时下降。

| 批次与命令 | 文件 | 对数 | v1.2.5 ms | 候选 ms | 中位数之比 | 逐对中位数 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| mixed · `cp` | 200 | 12 | 142.67 | 158.08 | +10.80% | +1.29% |
| mixed · `cp` | 512 | 12 | 335.87 | 338.25 | +0.71% | +0.84% |
| mixed · `cp -b` | 200 | 12 | 633.12 | 565.12 | −10.74% | −10.99% |
| mixed · `mv -b` | 200 | 12 | 454.30 | 438.04 | −3.58% | −3.74% |
| copy · `cp` | 200 | 32 | 156.11 | 158.68 | +1.64% | +2.90% |
| copy · `cp` | 512 | 32 | 363.46 | 371.02 | +2.08% | +2.64% |

首批 200 个文件的两种统计口径差异较大，第二批只跑普通复制。额外的目录项检查在空目录复制时有小幅开销。备份场景的结果只代表本机和上述目录规模。

## 被测程序

Windows x64 build 26300，NTFS 默认不区分大小写，测试目录可生成 8.3 短名。Python 3.14.3、Node.js 24.18.0、Git Bash 5.3.20、WSL Ubuntu 24.04 Bash 5.2.21、Windows 和 Linux jq 1.8.2。候选使用 [build-dist.sh](../../../../build-dist.sh) 的 `BUILD_STD=1` 模式、`nightly-x86_64-pc-windows-gnu`（`69d1f356e`）、`SOURCE_DATE_EPOCH=1798540886`。从提交源码重新导出并独立构建的文件与受测程序逐字节一致。未添加 crate，两版引擎均为 3,311,616 字节，约 3.16 MiB。

| 文件 | SHA-256 |
| --- | --- |
| v1.2.5 EXE | `35e3017c57abb23c9e196387b8fbb31d2bb967d19c2b1d1cebb373ec686b44d6` |
| 本地候选 EXE | `1451a4f9ac6f064419b7087b42306b9018e733d9d4b474ed43447fb5975064f5` |
| v1.2.5 MCP 参照 ZIP | `800defee28670dbc603e686084a59d604e29edfe045f817449e35cb713811513` |
