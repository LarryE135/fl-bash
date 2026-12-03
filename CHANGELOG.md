# Changelog

All notable changes to `flash-sh` (distributed via `fl-bash`) are documented in this file.

## [Unreleased]

## [1.0.2] - 2026-12-03

### Security
- **Fixed: `${!x}` indirect expansion executed code in every released version up to and including v1.0.1.** In flash-sh 0.1.9 (the version in this repository's first commit and the one bundled in dsh-flash-presets 0.3.4 on npm; verified), v1.0.0 and v1.0.1 the *value* of `x` was parsed and run as shell code, so e.g. `x='a}$(touch /tmp/PWNED)${b'; echo "${!x}"` ran `touch`. Builds older than 0.1.9 are not in this repository and were not tested, but most likely carry the same code and are affected too. A `flash-sh --version` of 0.1.9 does **not** mean you are safe. Anyone who lets untrusted text reach a variable used with `${!x}` should upgrade to 1.0.2. Details of the fix follow.
- **`${!x}` indirect expansion no longer runs code (`src/expand.rs`, `src/parser.rs`)**: the value of `x` was spliced into `"${...}"` and parsed as a script, so `x='a}$(cmd)${b'` ran `cmd`. The target is now checked like bash's valid-name test: a variable name, `name[@]` / `name[*]`, `name[SUB]`, a positional number, or a special parameter (`@ * # ? - $ !`). A target that is not one of these shapes fails with `<value>: invalid variable name` (exit 1) and nothing runs; a well-formed `name[SUB]` whose subscript is not valid arithmetic (`a[$y]` with `y='$(cmd)'`) fails with the arithmetic error instead. `unset x; ${!x}` now reports `x: invalid indirect expansion` like bash 5. A subscript is read as one word and may use `$name`, `${name}`, `${name[i]}`, `${#name}`, `$((...))`, `$[...]`, `~` and quotes; `$(...)`, backquotes, process substitution and expansion operators inside it are refused (bash would run them). `${!@}` / `${!*}` now join the positional parameters with a space and check the result as one name (`set -- a b; ${!@}` is `a b: invalid variable name`, as in bash); before, the joined text was parsed as code. `${!prefix*}`, `${!prefix@}`, `${!arr[@]}`, `${!arr[*]}` are unchanged.
- **`${!x}` subscripts are evaluated read-only (`src/arith.rs`, `src/expand.rs`)** — *stricter than bash*: the subscript of an indirect target may not assign. `=`, `+=` and the other compound assignments, `++` and `--` fail with `assignment not allowed in an indirect expansion subscript` (exit 1) and nothing is written, also when the assignment is reached through a variable's value (`x='a[i]'` with `i='PATH=7'`) or a nested `$((...))` / `${a[...]}`. bash performs these assignments (`x='a[PATH=0]'; : "${!x}"` sets `PATH=0`), so the variable written would come from data. Arithmetic gains a read-only evaluation mode for this; subscripts written in the script itself (`${a[n++]}`, `${!x[n++]}`) are unchanged.

### Fixed
- **`${!ref}` on a nameref (`src/expand.rs`)**: expands to the name the reference points at, following a chain to its end (`v=hello; declare -n r=v; echo "${!r}"` prints `v`), like bash 5.2; `local -n` too. Before it gave the target's value or failed with `invalid variable name`.
- **`set -u` and `${!x}` (`src/expand.rs`)**: an unset positional target (`${!1}` with no arguments), `${!@}` / `${!*}` with no arguments, and an unset target variable or element now fail with bash's `!1: unbound variable` / `!x: unbound variable` (exit 127 for `-c`, 1 for a script file, as other `set -u` errors). Before, `${!1}` and `${!@}` expanded to nothing and the message named the target (`nosuch: unbound variable`).
- **Bad array subscripts no longer pick a default element (`src/builtins.rs`, `src/shell.rs`, `src/expand.rs`)**: `unset 'a[SUB]'`, `printf -v 'a[SUB]'` and `read 'a[SUB]'` evaluate `SUB` like an assignment (with `$i` / `${i}` / `$((...))` expanded first) instead of falling back to the last element (`unset`) or element 0 (`printf -v`) when it did not evaluate; `read 'a[1]'` now assigns the element instead of creating a variable named `a[1]`, and `printf -v 'h[$k]'` uses the value of `$k` as the key. An arithmetic error ends the script with status 1 like bash; a subscript that would run a command (`a[$(cmd)]`, backquotes) prints `a[...]: bad array subscript` and fails with status 1 (*stricter than bash*, which runs it). A negative index before the first element is `a[-9]: bad array subscript` everywhere (`a[-9]=x` and `declare 'a[-9]=x'` fail, `a=([-9]=x)` reports it and skips the element as bash 5.2 does (bash 5.3 ends the script there), `unset 'a[-9]'` and `printf -v` / `read` fail with status 1, `(( a[-9]=1 ))` is an arithmetic error) instead of writing or deleting element 0. `unset 'a[@]'` empties the array (it stays declared, as in bash) instead of deleting its last element; `unset 'a[]'` does nothing; unsetting an element of a readonly array fails. `[[ -v 'a[SUB]' ]]` / `test -v 'a[SUB]'` evaluate `SUB` as arithmetic like bash (`a[1+1]`, `a[-1]`, `a[@]`) instead of accepting only a literal number. `printf -v`, `read`, `read -a`, `mapfile` and `getopts` reject names that are not valid identifiers (`not a valid identifier`) instead of creating them.

### Added
- **Operators on an indirect expansion (`src/parser.rs`, `src/expand.rs`, `src/ast.rs`)**: `${!x:-w}` `${!x-w}` `${!x:=w}` `${!x=w}` `${!x:+w}` `${!x+w}` `${!x:?m}` `${!x?m}` `${!x#p}` `${!x##p}` `${!x%p}` `${!x%%p}` `${!x/a/b}` (and `//`, `/#`, `/%`) `${!x^}` `${!x^^}` `${!x,}` `${!x,,}` `${!x~}` `${!x@Q}` (and the other `@` transforms) and `${!x:off:len}` now work as in bash 5.2: the indirection is resolved first, with exactly the same name check as `${!x}` (an invalid target is `<value>: invalid variable name`, exit 1, and runs nothing for every operator) and the target's subscript evaluated read-only; then the operator is applied to the parameter it names (`x=y; y=hello; echo ${!x^}` prints `Hello`, `${!x:=v}` assigns `y`). The operator's own words (the default, the pattern) are expanded normally and only when needed. Errors name the indirect expansion as bash does (`!x: parameter null or not set`, `!x: unbound variable` under `set -u` except for the `-` `=` `+` `?` family). On a nameref the operator applies to the name it points at. `${!x:=v}` with a subscripted target (`x='a[5]'`) is `a[5]: invalid variable name`, as in bash. `${#!x}` stays a bad substitution (bash agrees). Before, all of these were `bad substitution`.

## [1.0.1] - 2026-12-02

### Security & Undefined-Behavior Fixes (P0)
- **Unix `kill` bounds & process-group isolation (`src/jobs.rs`, `src/builtins.rs`, `src/proc.rs`, `src/timeout.rs`)**: split `signal_pid` (single PID only, rejecting `pid == 0`, `pid > i32::MAX`, and out-of-range signals) from `signal_pgid` (shell-owned jobs only, rejecting `pgid <= 1`), eliminating the risk of `kill(-1, sig)` / `kill(0, sig)` broadcasting signals across user sessions.
- **Unix `dup_std` UB fix (`src/shell.rs`)**: validate `n >= 0 && fcntl(n, F_GETFD) >= 0` *before* constructing `BorrowedFd::borrow_raw(n)`.
- **Private CSPRNG temp files (`src/shell.rs`, `src/expand.rs`, `src/applets/fs_ops.rs`)**: process substitution `<(cmd)` / `>(cmd)` and `mktemp` now use OS CSPRNG (`BCryptGenRandom` / `/dev/urandom`), `O_CREAT | O_EXCL` (`create_new(true)`), and mode `0600` (files) / `0700` (directories) on Unix.

### Reliability, Protocol & Panic-Safety Hardening (P1)
- **Process tree & signal handling (`src/proc.rs`, `src/timeout.rs`, `src/jobs.rs`, `src/applets/awk.rs`)**: flush stdout before `TerminateJobObject` on Windows; close Job handles on `AssignProcessToJobObject` failure with `TerminateProcess` fallback in `timeout`; reject negative signals and treat `timeout -s 0` as no-op; reap `JobCtl.children` on `unregister` and track `awk` `system()` and pipe children; replace Unix `static mut` signal globals with atomics, set `O_NONBLOCK` on self-pipe, save/restore `errno`, and use default helper thread stack size.
- **`--standby` (`FSH1`) hardening (`src/main.rs`, `src/shell.rs`)**: enforce cumulative frame (64 MiB) and env (4 MiB) byte limits with incremental `Read::take` reads (no upfront allocation from untrusted length prefixes); strip `FLASH_SH_APPLET` in `run_standby` and non-applet `build_command`; distinguish clean 0-byte EOF (`exit 0`) from malformed magic (`exit 2`); normalize `cwd` via `path::to_native`.
- **Release `panic = "abort"` / OOM / stack-overflow hardening**: safe clamped `safe_duration` for `--timeout` / `timeout` / `read -t`; handle `NaN` / `inf` safely in `printf` `c_exp` / `c_general` and eliminate O(N²) zero-padding; bound `printf` / `awk` / `nl` widths, `awk` `NF`/field indices/recursion depth, `jq` string multiplication/`setpath` indices/`paths` depth/`unsigned_abs`, shell/arith/sed/find parser nesting, `source` nesting, Windows `shebang_for` recursion, and `globstar` / `du -L` symlink cycles; add MSVC `/STACK:8388608` in `build.rs`.
- **CI fix (`.github/workflows/ci.yml`)**: fixed Linux conformance summary Python `SyntaxError` and pinned `actions/cache` to a commit SHA.

### Correctness, Licensing & Docs (P2–P3)
- **`jq` `$ENV` & `awk` `ENVIRON` (`src/fast.rs`, `src/applets/jq.rs`, `src/applets/awk.rs`)**: pass shell-exported variables and temp assignments into in-process `jq` and `awk` (and exclude `find -okdir` from stateless fast path).
- **Path & applet edge cases (`src/path.rs`, `src/applets/find.rs`, `src/applets/sed.rs`)**: fix `path::normalize("../../a")` and `path::normalize("/../a")`, `path::resolve` prefix handling, `cygpath --`, `find -delete` via `symlink_metadata`, and atomic same-directory temp file + rename for `sed -i` with saturating math & 64 MiB pattern/hold space caps.
- **License & test hygiene**: added Unix-only `libc 0.2.191` to `NOTICE`, `THIRD_PARTY_LICENSES.md`, and `THIRD_PARTY_LICENSE_TEXTS.txt`; explicit UTF-8 in `tests/jq/run.py`; non-zero exit on failures in `tests/windows/wintest.py`; `--locked` & configurable `LOG_FILE` in `build.sh` / `build-dist.sh`.
- **Prebuilt Windows x64 binary (`1,739,776 B`, 1.66 MB)**: SHA-256 `5fb53626b131d7acd7e67549f1c54bbeb404ad9a2d4ba491a110291443296c41` (`cargo test` 31/31, `jq` 181/181, `wintest` 30/30, zero host path leaks).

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
