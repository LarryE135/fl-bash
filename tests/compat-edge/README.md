# flash-sh 边界差分测试

独立于原 conformance，使用 Python 3.10+ 标准库。需要真正的 GNU Bash、参照端的常用 GNU 工具，以及已编译的 flash-sh。不要把会自转发的 `bash` 或 `sh` 当参照。Windows 默认使用 Git for Windows 的 Bash，Linux 默认使用 `/bin/bash`。在仓库根目录执行：

```powershell
# Windows：用 GNU 工具链构建时的示例；也可以替换成部署的 exe 路径
cargo +stable-x86_64-pc-windows-gnu build --release --locked --target-dir target/gnu
$exe = 'target/gnu/release/flash-sh.exe'
python -X utf8 tests/compat-edge/run.py $exe --json target/edge-win.json
python -X utf8 tests/compat-edge/standby.py $exe
# 只测扩展集，或合并运行基线和扩展集
python -X utf8 tests/compat-edge/run.py $exe --suite extended --json target/edge-extended.json
python -X utf8 tests/compat-edge/run.py $exe --suite all --json target/edge-all.json
# 单项复测：仅运行命令模式和预热模式
python -X utf8 tests/compat-edge/run.py $exe --only io/redirect-protect --modes c standby --json target/one.json
# 与当前 main 908 项最新基线对照（检测回归）
python -X utf8 tests/compat-edge/diff_baseline.py docs/compat/logs/main/compat-edge-all-diffs.json target/edge-all.json
# 或与 v1.0.5 发布基线 / 200 条深度增量基线对照
python -X utf8 tests/compat-edge/diff_baseline.py docs/compat/logs/v1.0.5/compat-edge-all-diffs.json target/edge-all.json
python -X utf8 tests/compat-edge/run.py $exe --suite extended --only deep- --json target/edge-deep.json
python -X utf8 tests/compat-edge/diff_baseline.py docs/compat/logs/v1.0.5/compat-edge-deep-diffs.json target/edge-deep.json
```

最新版本的完整兼容性实测状态、脱敏基线日志、剩余差异清单及跨设备续测指引见 [docs/compat/README.md](../../docs/compat/README.md)。

```sh
# Linux
cargo build --release --locked
python3 tests/compat-edge/run.py target/release/flash-sh --ref /bin/bash --json target/edge-linux.json
python3 tests/compat-edge/standby.py target/release/flash-sh
```

## 选择用例

- 不传 `--suite` 等同于 `--suite base`，保留 v1.0.4 发布时的 `cases.txt` 基线。
- `--suite extended` 运行 `extended.txt` 的 502 条组合测试：492 条各跑文件、`-c`、预热三种模式，另有 8 条 CLI 语法检查和 2 条指定 `case.sh` 的 CLI 测试，共 1,486 次比较。`--suite all` 合并两套，共 908 个 ID、2,680 次比较。各套件可叠加 `--only`、`--modes` 和 `--no-inproc`。
- [新增 200 条的结果与复现](../../docs/compat/deep-v1.0.5.md)：`--suite extended --only deep-effects/` 专测写盘与求值副作用。两条涉及连续反斜杠的脚本指定 `case.sh`，避免 Git Bash 在 Windows 的 `-c` 传参中改变原文；仅选 `--modes file` 不会包括这些 CLI 用例。
- 例如，`--suite extended --only protect/` 对照 `set -C` 下的普通、合并、强制和追加重定向；`--only laststage/` 和 `--only writer/` 检查 `lastpipe` 末段是否跳过后续命令；`--only bindings/assoc-` 检查关联数组赋值。写入标记和输出文件由运行器在各自的临时目录内比较，不要在工作目录直接执行用例正文。
- 参照端需要 GNU 工具（包括 `awk` 对应的 gawk、grep、sed、coreutils、findutils 和 diffutils）。`read` 的返回值、`sed` 提前退出时保留的输入、`mv -n` 等随版本或平台而异。不能仅根据一组差分计数推算总体兼容率。

## 读结果

- `cases.txt` 中 `### 组/编号` 后是一个脚本。无额外参数的 394 条分别跑文件、`-c` 和预热模式；带参数的 12 条按行首给定 argv 单独跑一次，`{stdin}` 表示把正文从标准输入送入。合计 406 个 ID、1,194 次比较；不要直接执行整个文件。三种通用模式分别与 Bash 文件、Bash `-c`、Bash `-c` 对照，后两种共用同一份参照结果。
- 每次执行均使用全新的临时目录，限定环境变量，设置 `C.UTF-8` 和 UTC。Windows 保留当前 PATH 等必要环境；Git Bash 与 WSL 的 locale、路径和外部工具版本可能不同。文件模式下工作区有额外的 `case.sh`，glob 可能看到它。请比较相同模式的参照与候选。
- 比较原始 stdout、退出码、工作目录末态（相对路径、文件内容、目录、符号链接目标）和 stderr。输出 `diff` 含 `rc/out/files` 表示行为不同；`stderr-presence` 表示只有一端输出诊断；`stderr-text` 表示双方都有 stderr 但字节不同，不保证仅是措辞。超时/缺握手也是失败。只出现 `stderr-text` 时单列且不使进程失败；其余差异返回 1，无此类差异返回 0。这里只做差异发现，不是预设全绿的 CI 门禁。
- JSON 内 stdout/stderr 为原文或无效 UTF-8 时的 `{"hex":...}`；文件内容用十六进制。未对 CRLF、空白或诊断前缀做归一化。记录工作目录最终状态，不跟踪中间写入、mtime、权限位、工作目录以外的变化。不同进程产生的 PID 可不同。
- `--only` 按 ID 子串过滤；`--modes file c standby cli` 可选其中若干；`--jobs 1` 串行；`--timeout 6` 设置秒数；`--no-inproc` 只给候选加 `FLASH_SH_NO_INPROC=1`。若参照缺工具或版本不同，先核实 JSON 中的 Bash 输出，不能把每条差异都当成实现错误。
- `run.py` 对 standby 预先发送 FSH1，校验并剥离 FSHR；`standby.py` 另行在发送请求前等待 FSHR，检查进程环境替换、目录切换、空 stdin、双流与退出码、长命令和超时。两者测的是解释器边界，不是第三方插件池的调度策略。
- 仅运行仓库内经过审阅的受控脚本。本工具使用临时目录，并非 OS 沙箱；测试有意模拟本应拒绝但可能写盘的脚本。不要把不可信内容追加到用例库。
