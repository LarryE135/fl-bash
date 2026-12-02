# flash-sh 题目集（winsuite）

这是一套用来检查 **flash-sh**（Rust 写的 Bash 兼容 shell，给 DSH Windows 桌面端用）的题目。
每道题是一小段 bash 脚本，标准答案由 Linux 上的 GNU bash 5.2 跑出来。
在你的 Windows 电脑上让 flash-sh 把每道题再跑一遍，逐字节对答案，就知道它和真 bash 差多少；
顺带还会跑一组性能题，跟 Git Bash（以及装了的话 Niubash、WSL bash）比快慢。

## 最快的用法

1. 解压整个文件夹（`flash-sh.exe` 和 `run.cmd` 在同一层）。
2. **双击 `run.cmd`**。
3. 跑完会自动打开 `results\<时间>\report.html`，窗口里也有摘要。

不需要装 Python，Windows PowerShell 5.1（Windows 10/11 自带）或 PowerShell 7 都能跑。
装了 Git for Windows 会自动找到 Git Bash 作参照；没装也能跑，只是少了参照分和性能对比里的 Git Bash 一列。

## 文件夹里有什么

| 路径 | 是什么 |
|---|---|
| `run.cmd` | 双击入口，调用 `run.ps1` |
| `run.ps1` | 运行器（PowerShell 5.1 / 7 通用） |
| `flash-sh.exe` | 被测的 shell（打包时放进来的最终版） |
| `cases\<类别>\<题名>.sh` | 题目脚本，开头几行是题头 |
| `cases\<类别>\<题名>.stdin` | 有的题要从标准输入读数据 |
| `cases\<类别>\<题名>.out` | 标准答案（stdout 的原始字节） |
| `cases\index.json` | 题目清单 |
| `bench\*.sh` | 性能题 |

### 题头

```
# @category: printf          类别
# @exit: 0                   预期退出码
# @platform: any             any = 哪儿都跑；windows = 只在 Windows 跑（答案手写）
# @refdiff: gitbash: 原因    已知参照方差异（可多行）
# @timeout: 10               超时秒数，默认 10
```

`@refdiff` 记的是“参照 shell 本身就和 bash 5.2 不一样”的地方。比如 Git Bash（MSYS）不会按 PATHEXT 去找 `.cmd`/`.bat`，
又比如 MSYS 会改写传给 Windows 程序的参数里的路径和反斜杠。用 `-Mode ref` 直接和参照 shell 比的时候，这些题不同不算失败，
单独记成“已知差异”。

## 两种对照方式

- **`-Mode out`（默认）**：flash-sh 的输出和退出码对 `.out` / `@exit`。找到 Git Bash 时，Git Bash 也会对一遍 `.out`，
  报告里并排给出两边的分数，方便看出“题目在 Windows 上本来就过不了”的情况。
- **`-Mode ref -Ref gitbash`**：flash-sh 和参照 shell 逐题直接比（`-Ref` 可以是 `gitbash`、`niubash`、`wsl` 或某个 bash.exe 的路径）。

每道题都在新建的临时目录里跑（`HOME` 也是临时的），环境是 `LC_ALL=C.UTF-8`、`TZ=UTC`，超时会连同子进程一起结束。

## 常用参数

```
run.cmd -NoBench                 只做题，不跑性能
run.cmd -Only printf             只跑某一类（按 “类别/题名” 前缀匹配，如 -Only param/op-）
run.cmd -BenchOnly -BenchN 9     只跑性能，每项 9 次取中位数（默认 5 次）
run.cmd -FlashSh D:\x\flash-sh.exe -GitBash "D:\Git\bin\bash.exe"
run.cmd -Niubash C:\tools\niu.exe -Wsl     加上 Niubash 和 WSL bash 一起比性能
run.cmd -Jobs 4 -TimeoutSec 30
```

在 PowerShell 里也可以直接 `.\run.ps1 -NoBench`（如果提示脚本被禁止运行，用 `powershell -ExecutionPolicy Bypass -File .\run.ps1`）。

### 怎么找 flash-sh.exe

依次找：`-FlashSh` 参数 → `run.ps1` 同目录 → `bin\` 子目录 → 上一层目录 → 环境变量 `DSH_FLASH_SH_BIN` →
npm 全局目录里的 `dsh-flash-presets\vendor\win32-x64\flash-sh.exe` →
DSH 主目录（`%DSH_HOME%` 或 `%USERPROFILE%\.dsh`）下插件 vendor 目录里的 `flash-sh.exe`。

### 怎么找 Git Bash

`-GitBash` 参数 → `Program Files\Git\bin\bash.exe` → `Program Files (x86)` → `%LOCALAPPDATA%\Programs\Git` →
注册表 `GitForWindows\InstallPath` → `git.exe` 所在目录的上一层。Niubash 找 PATH 里的 `niu.exe`；WSL 只在加 `-Wsl` 时启用。

## 报告里有什么

- 总通过率、分类通过率（有 Git Bash 时并排给出它对 `.out` 的分数）
- 每道失败题的差异（预期 vs 实际，`\r` 显示成 `\r`）、退出码、stderr
- 性能对比表：每个场景各 shell 的中位数毫秒，以及 flash-sh 相对 Git Bash 的倍数（小于 1 表示 flash-sh 更快）
- 环境：Windows 版本、CPU、PowerShell 版本、各 shell 的路径和版本

`report.json` 是同样内容的机器可读版。有失败题时 `run.ps1` 退出码为 1，全过为 0，找不到 flash-sh 为 2。

## 题目覆盖

引号与转义、IFS、参数展开（含 `${x@Q}` 等）、数组、关联数组、printf、read 各选项、heredoc、trap 与 `set -e`、pipefail、
子 shell 与作用域、glob 与 shopt、算术边角、`[[ ]]` 与正则、case、函数与递归、eval/source、退出码、后台任务（jobs/wait -n/kill）、
UTF-8 与中文文件名、CRLF（Windows）、Windows 路径互转（含 cygpath）、PATHEXT 与 `.cmd`/`.bat`（Windows）、大输出、
awk、sed、grep、find、xargs、diff 等小工具，以及 agent 常写的片段（mkdir/heredoc 写文件、grep -rn、sed -i、git、trap 清理……）。

性能题：启动、算术循环、管道、echo/printf、外部命令、字符串、函数调用、内置工具、agent 混合（原 winbench 的 9 项），
加上文件 IO、大量小文件、git、长管道、sed/awk/grep。

## 重新生成题目（开发者用，需要 Linux + bash 5.2 + gawk）

题目源在仓库的 `winsuite/src/`（若存在离线题库生成器）或直接维护于 `winsuite/cases/`：

```
python3 gen.py            # 写 cases/，并用本机 bash 5.2 生成 .out 和 @exit
python3 gen.py --check    # 只数题
python3 run_linux.py <flash-sh 的 Linux 版> -j 6   # 在 Linux 上自测
```
