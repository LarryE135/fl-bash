#!/bin/sh
# 开发构建（Linux 本机或指定 target）：build.sh [target]  日志 /tmp/build.log，末行 "DONE rc"
# 工具链环境（RUSTUP_HOME / CARGO_HOME / mingw 链接器），示例见 env.sh.example
[ -n "${FLASH_SH_ENV:-}" ] && . "$FLASH_SH_ENV"
cd "$(dirname "$0")"
export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-/tmp/fsh-target-sym} CARGO_PROFILE_RELEASE_STRIP=false CARGO_PROFILE_RELEASE_INCREMENTAL=false  # 开发构建保留符号，便于 perf
LOG_FILE=${LOG_FILE:-/tmp/build.log}
if [ -n "$1" ]; then cargo build --release --locked --config "profile.release.package.flash-sh.codegen-units=4" --target "$1" > "$LOG_FILE" 2>&1; else cargo build --release --locked --config "profile.release.package.flash-sh.codegen-units=4" > "$LOG_FILE" 2>&1; fi
echo "DONE $?" >> "$LOG_FILE"
