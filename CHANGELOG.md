# Changelog

All notable changes to `flash-sh` (distributed via `fl-bash`) are documented in this file.

## [1.0.0] - 2026-12-02

### Highlights
- **First public open-source stable release (`v1.0.0`)** of the complete `flash-sh` (`fl-bash`) Rust source code, test suites (`tests/`, `winsuite/`), and Linux/Windows GitHub Actions CI under the MIT License (graduating the finalized `0.1.9` release codebase to `1.0.0`).
- **Prebuilt Windows x64 binary (`1,725,952 B`, 1.65 MB)** — SHA-256 `bfe811d4b5694d8ca0c0bcec0781e29df065086e82fb324e7738038b984df12e` (`--version`: `flash-sh 1.0.0 (bash-compatible subset)`, 18 normal Rust crate dependencies, zero non-system DLLs, zero build-host paths).

### Included Engine Milestones (from 0.1.8 / 0.1.9 pre-release)
- **`--standby` handshake & stdin isolation (`src/main.rs`)**: emit and flush the 4-byte `"FSHR"` readiness magic after process & Job Object initialization before reading a single `FSH1` frame, then redirect command fd 0 (stdin) to `NUL` / `/dev/null`.
- **`sed` iterative backref VM (`src/applets/sed.rs`)**: replaced recursive backtracking with an iterative heap-stack bytecode VM (eliminating stack overflow on pathological patterns and returning exit code `1` on step-budget exhaustion); continue processing subsequent files when an input file is missing.
- **`awk` raw-byte / GBK safety (`src/applets/awk.rs`)**: preserved non-UTF-8 / GBK raw bytes without adding `unsafe`.
- **`date` parsing (`src/applets/sys_ops.rs`)**: fixed two-digit timezone offset parsing and rejected invalid calendar dates cleanly.
- **Verification**: `cargo test` 30/30, `jq` 181/181, `wintest` 30/30, `sed` differential 1200/1200, `conformance` 434/461 vs Git Bash on Windows.

## [0.1.8] - 2026-11-26

- Upgraded `sed` to byte-safe `regex::bytes` with built-in backreferences (1,188/1,200 differential pass rate).
- Added Schwartzian key transform to `sort -k` (200k-line sort reduced from 612 ms to 97 ms).
- Added GNU `date -d` calendar arithmetic, IANA `TZ` support, and GBK-safe `cut -c`.
- Windows x64 binary: `1,721,344 B` (1.64 MB), 18 normal crates.

## [0.1.7] - 2026-11-26

- **Four-stage architecture & size overhaul**: removed `uutils`, `ICU4X`, and `fancy-regex` (**225 → 18 normal crates**), cutting the Windows x64 binary from `7.51 MB` to `1.60 MB` (-78.7%).
- Implemented all built-in coreutils, `sed`, `awk`, `grep`, `diff`, `find`, `xargs`, and `jq` as in-process Rust applets.
- Added `--standby` single-use pre-warmed worker mode (`FSH1` protocol) and nightly `BUILD_STD=1` size-optimized build script (`build-dist.sh`).

## [0.1.6] - Baseline

- Initial Windows x64 baseline (`7,878,656 B`, 225 crates, uutils-backed applets) with Job Object process-tree cleanup and POSIX/Windows path bridging.
