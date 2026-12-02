#!/bin/sh
# 逐行 read（延迟交还）差分随机测试：生成管道 / heredoc / here-string / 文件 / exec fd 上 read 与各种消费者混合的脚本，
# 逐字节对照 bash，并对照 FLASH_SH_READ_BYTES=1（逐字节读）。用法：run.sh FLASH_SH_BIN [每批条数] [种子...]
B=${1:?flash-sh binary}; N=${2:-160}; shift 2 2>/dev/null; SEEDS=${*:-11 23}
D=$(dirname "$0"); T=$(mktemp -d)
for s in $SEEDS; do python3 "$D/gen_fuzz.py" "$N" "$s" > "$T/c$s.txt"; python3 "$D/difftest.py" "$B" "$T/c$s.txt" -j 3 | tail -n 20; done
rm -rf "$T"
