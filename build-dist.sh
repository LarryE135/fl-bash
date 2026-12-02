#!/bin/sh
# 发行构建（体积优先）：fat LTO + opt-level z + 1 codegen unit + panic=abort。
# build-dist.sh [target]，默认 x86_64-pc-windows-gnu。日志 /tmp/dist.log，末行 "DONE rc"
# 极致压缩（四阶段，需 nightly + rust-src）：BUILD_STD=1 ./build-dist.sh [target]
# 实验用：CARGO_ARGS="--config ..." 原样传给 cargo
# 工具链环境（RUSTUP_HOME / CARGO_HOME / mingw 链接器），示例见 env.sh.example
[ -n "${FLASH_SH_ENV:-}" ] && . "$FLASH_SH_ENV"
export LANG=C LC_ALL=C
cd "$(dirname "$0")"
TARGET=${1:-x86_64-pc-windows-gnu}
export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-/tmp/fsh-target-dist} CARGO_PROFILE_RELEASE_LTO=fat CARGO_PROFILE_RELEASE_OPT_LEVEL=${CARGO_PROFILE_RELEASE_OPT_LEVEL:-z} CARGO_PROFILE_RELEASE_CODEGEN_UNITS=1 CARGO_PROFILE_RELEASE_INCREMENTAL=false
# 去掉构建机路径：exe 里的路径字符串映射到中性前缀（cargo 注册表 → /cargo，本 crate 源码 → /src，
# rustup 工具链自带的 rust-src → /rustc/<commit>）。
SRC_DIR=$(pwd -P)
CARGO_HOME_P=$(cd "${CARGO_HOME:-$HOME/.cargo}" && pwd -P)
TOOLCHAIN_ARG=""
BUILD_STD_ARGS=""
EXTRA_FLAGS=""
if [ "${BUILD_STD:-0}" = "1" ]; then
  NIGHTLY_TC=${NIGHTLY_TOOLCHAIN:-nightly-$TARGET}
  TOOLCHAIN_ARG="+$NIGHTLY_TC"
  SYSROOT=$(rustup run "$NIGHTLY_TC" rustc --print sysroot)
  RUSTC_COMMIT=$(rustup run "$NIGHTLY_TC" rustc -vV | sed -n 's/^commit-hash: //p')
  BUILD_STD_ARGS="-Z build-std=std,panic_abort -Z build-std-features=optimize_for_size"
  EXTRA_FLAGS="-Z location-detail=none -Z fmt-debug=none -Z merge-functions=trampolines -Z unstable-options -C panic=immediate-abort"
  case "$TARGET" in
    *windows-gnu)
      EXTRA_FLAGS="$EXTRA_FLAGS -C link-self-contained=yes"
      BUILD_STD_ARGS="$BUILD_STD_ARGS -Z target-applies-to-host -Z host-config"
      export CARGO_HOST_RUSTFLAGS="-C link-self-contained=yes"
      ;;
  esac
else
  SYSROOT=$(rustc --print sysroot)
  RUSTC_COMMIT=$(rustc -vV | sed -n 's/^commit-hash: //p')
fi
REMAP="--remap-path-prefix=$CARGO_HOME_P=/cargo --remap-path-prefix=$SRC_DIR=/src --remap-path-prefix=$SYSROOT/lib/rustlib/src/rust=/rustc/$RUSTC_COMMIT"
[ "$CARGO_HOME_P" = "${CARGO_HOME:-$HOME/.cargo}" ] || REMAP="$REMAP --remap-path-prefix=${CARGO_HOME:-$HOME/.cargo}=/cargo"
TARGET_ENV=$(printf '%s' "$TARGET" | tr '[:lower:]-' '[:upper:]_')
export "CARGO_TARGET_${TARGET_ENV}_RUSTFLAGS=${RUSTFLAGS:+$RUSTFLAGS }$REMAP${EXTRA_FLAGS:+ $EXTRA_FLAGS}"
LOG_FILE=${LOG_FILE:-/tmp/dist.log}
cargo $TOOLCHAIN_ARG build --release --locked --target "$TARGET" $BUILD_STD_ARGS $CARGO_ARGS > "$LOG_FILE" 2>&1
echo "DONE $?" >> "$LOG_FILE"
