# Changelog

All notable changes to `flash-sh` (distributed via `fl-bash`) are documented in this file.

## [1.0.9] - 2026-12-17

### Performance
- **Linear-space `diff` & streaming `-q` (`src/applets/diff.rs`)**:
  - Replaced Myers per-iteration state cloning ($\Theta((N+M)\cdot D)$ memory) with zero-copy `Line<'a>` (`memchr_iter`), open-addressed `u32` line-key interning (no `HashMap`), exact missing-line pruning, Eugene Myers (1986 §4b) linear-space bidirectional divide-and-conquer, and incremental $O(N)$ `unified()` hunk line tracking.
  - Added 64 KiB chunked streaming `brief_files_fast` for `diff -q` without ignore flags and $O(N)$ normalized-key comparison without Myers for `diff -q` with `-i`/`-b`/`-w`/`-B`/`--strip-trailing-cr`.
  - Paired A/B vs `v1.0.8` Dist: `diff` 50k/500 edits peak commit memory **`1,559 → 14.2 MiB` (110×)** & latency **`309 → 29.8 ms` (-90.3%)**; `diff -q` 50k/500 edits **`1,559 → 0.84 MiB` (1,865×)** & **`303 → 15.8 ms` (-94.8%)**; `diff` 5k all-different **`1,541 → 4.0 MiB` (385×)** & **`765 → 16.6 ms` (-97.8%)**; `diff` 2k repeated tokens **`209 → 1.67 MiB` (126×)** & **`119 → 31.5 ms` (-73.5%)**.
- **Constant-memory streaming for 12 text applets (`src/applets/text.rs`)**:
  - Added shared non-generic streaming helpers (`open_in_file`, `is_seekable_file` with Windows `GetFileType == FILE_TYPE_DISK` and Unix end-byte probe for `/proc`/`/sys`, `memchr`-accelerated `read_record_ex` replacing `BufReader::read_until`, 256 KiB `stream_copy_n`, and reverse `rfind_nth_line_start`).
  - Converted `head` (negative `-n`/`-c`), `tail`, `uniq`, `nl`, `fold`, `tac` (256 KiB reverse chunks with exact overlapping multi-byte separator handling), `comm`, `paste` (preserving named-file-open-before-stdin semantics), `join` (slice-range streaming merge buffering only equal-key runs), `split`, `base64 -d`, and `od` (`u64` seek-skip + 16 KiB batched formatting + streaming `-S`) from whole-file buffering to constant-memory streaming (**`0.77–1.53 MiB`** peak commit RAM on 16–128 MiB inputs, **65×–648×** memory reduction; `uniq` -63.4%, `fold` -66.2%, `join` -83.8%, `tail` -64.5%, `paste` -22.4%, `nl` -23.7%, `split` -16.0%, and `cut` 100k -47.3%).
- **Parallel numeric `sort -n` (`src/applets/text.rs`)**:
  - Added fast $\le 15$-digit integer parsing in `leading_num` and IEEE-754 order-preserving `u64` packed `(key, idx)` parallel merge sort (`par_sort_num`) for single-key `sort -n` (500k lines: **`117.5 → 51.9 ms`, -55.8%**).
- Zero new crate dependencies; Windows x64 Dist (`BUILD_STD=1`): **1,916,928 B** (+24 KiB vs `v1.0.8`); Windows x64 Stable MSVC (CI): **2,258,944 B**.

### Verification
- Added 510-case DP-oracle unit test `linear_myers_matches_dp_oracle` in `src/applets/diff.rs` and `perf_streaming_and_linear_diff_regressions` in [tests/compat_regressions.rs](tests/compat_regressions.rs).
- **76/76** Rust unit & black-box tests (`cargo test --release --locked`, 48 unit + 28 integration), **181/181** `jq`, **30/30** Windows special, **17/17** Linux process tests, **5/5** standby, **908/908** `compat-edge --suite all` & **886/886** `--no-inproc` (**0 regressions**, Dist == Stable 908/908 parity), **772/785** WinSuite (`new_fail: 0`), **462/490 (94.3%)** Windows CI Conformance (460/490 local, `new_fail: 0`), **485/490 (99.0%)** Linux Conformance vs GNU Bash, and `audit-6234198` evidence replays (`paste` 144/144, `od` 224/224, `nl` 57/57, `comm` 41/41, `base64/extra` 60/60, `text`/`ranges`/`uniq` 0 regressions).

## [1.0.8] - 2026-12-16

### Fixed
- **Priority `v1.0.7` (`6234198`) audit regressions (F01–F03)**:
  - `tee` (F01, `src/applets/text.rs`): implemented 5-mode `--output-error` policy (`warn`, `warn-nopipe`, `exit`, `exit-nopipe`, default) with unbuffered 8 KiB direct fd writes (stdout first, then files), immediate exit 1 without touching later targets on `exit`/`exit-nopipe` open or write failure, and immediate SIGPIPE (`141`) on default broken pipe.
  - `cmp` (F02, `src/applets/small.rs`): enforced `i64::MAX` upper bound on skip/limit values, supported leading whitespace, `+`/`-0`, `0x` hex, `0` octal, and GNU `k`/`kB`/`KB`/`KiB`..`EiB` suffixes while rejecting `c`/`w`/`b`, used `SeekFrom::Current` on regular files, and switched comparison to an unmonomorphized 8 KiB chunked reader (~2× faster on 5 MB identical inputs).
  - `base64` (F03, `src/applets/text.rs`): accepted leading ASCII whitespace, `+`, and `-0` in `--wrap`/`-w` while preserving strict `=` padding validation in `-d`.
- **Shell & builtins (`src/builtins.rs`, `src/expand.rs`, `src/shell.rs`, `src/jobs.rs`)**:
  - POSIX redirections: ran brace expansion before `expand_nosplit` under `set -o posix` so `printf NEW > {x,y}` fails as an ambiguous redirect without splitting/globbing `$v` or `*.log`.
  - `unset`: clustered short flags, `-nv`/`-vn` nameref-only deletion with readonly checks, `-v -f` conflict rejection, exit 2 on unknown options, and scalar subscript restriction to `[0]`.
  - `EXIT` traps & POSIX `return`: prevented self-reinstalled `EXIT` traps from re-firing; returned exit code 2 for top-level/EXIT-trap invalid `return` under `set -o posix`.
  - `type` / `command` / `hash`: clustered option flags (`-at`/`-ap`/`-aP`/`-af`/`-tf`), `--`, `-f` function bypass, `-P` PATH-only lookup, function definition display, mixed `command -v`/`-V` exit status, and full `hash` (`-r`/`-d`/`-t`/`-p`/`-l`/`--`, cleared on `PATH` change).
  - `wait`: supported array subscript targets in `-p` (unset before waiting) and forgot waited PIDs under `set -o posix` so re-waiting returns 127.
  - `printf -v` & `%Q`: truncated `printf -v` values at the first NUL byte and implemented `%Q` (raw precision truncation before shell quoting and field width).
  - `getopts`: clamped `OPTIND` to `$# + 1`, honored `OPTERR=0`, unset `OPTARG` on non-silent missing option argument, handled leading `::`, and advanced `OPTIND`/`OPTARG` before validating/assigning target variables.
  - `mapfile` & `umask` & `test`: trimmed whitespace on `mapfile` numeric arguments with `u32` `-O` index wrap; accepted `0..=0o7777` octal masks and printed symbolic output for `umask -S <mode>`; implemented `test`/`[`/`[[` `-ef` via file-ID comparison (hardlinks) and rejected empty paths in `-ef`/`-nt`/`-ot`.
- **Built-in applets (`src/applets/{fs_ops,sys_ops,text,small,mod}.rs`, `src/fast.rs`)**:
  - `mv`: rejected `-t`+`-T`, multiple `-t`, and extra `-T` operands; separated interactive flags from `--update=older|none|none-fail`; checked skip policy before hardlink same-file error; compared `lstat` mtime for `-u`; added `--strip-trailing-slashes` and `-b`/`--backup`/`-S`.
  - `touch`: combined `-r ref -d spec` using ref atime/mtime as base (preserving base offset for pure relative offsets across DST and supporting leading `UTC` TZ tokens); added `-h`/`--no-dereference` (`AT_SYMLINK_NOFOLLOW` / `FILE_FLAG_OPEN_REPARSE_POINT`).
  - `realpath`: preserved literal `\` in relative output on non-Windows and fixed all 48 `-s`/`-se`/`-L`/`-eL` missing-parent, non-directory-intermediate, and dangling-symlink cases.
  - `paste` / `nl` / `comm` / `od` / `tail` / `cut` / `tr`: parallel `paste` opens/reads named files before consuming stdin `-`; `nl` detects line-number overflow and honors `RE_DOT_NOT_NULL` in `C`/`C.UTF-8`; `comm` suppresses default order warnings until an unpairable line is seen; `od` adds `--endian`, short aliases (`-D/-O/-h/-l/-I/-L/-F/-H/-X/-S`), shortest round-trip float formatting, and multi-type column padding; `tail` rejects `-2q`; `cut -c` uses byte mode in `C`/`POSIX` locale; `tr` warns on ambiguous octal escapes `> \377`.
  - `nproc` / `uname` / `sleep`: `nproc` handles `--`, unknown option rejection, Unix `_SC_NPROCESSORS_ONLN` under `--all`, and exported `OMP_NUM_THREADS`/`OMP_THREAD_LIMIT`; `uname` supports `--`/`--help`/`--version`/`-p`/`-i` (`unknown`, omitted in `-a`) and real `libc::uname`; `sleep` supports GNU option permutation, `--`, hex floats (`0x1p-10s`), and `-0`.

### Performance & Binary Size
- Outlined `unset_builtin` and cold builtins, deduplicated cold error formatters (`err_msg`/`err_extra`/`err_val`/`err_arg_for`, `Shell::err_kv`/`err_kv2`), merged `od` float formatting (removing the sole `f32::parse` monomorphization), de-monomorphized `cmp_readers`, and reused `HashMap<String, String>` for `hash_tbl`.
- Paired A/B vs official `v1.0.7` Dist: all 6 core long shell loops faster (**-1.3% to -5.3%**), `cmp` 5 MB **-50.8%**, `cut -c` in `C` locale **-40.1%**, `unset` **-7.6%**, `mapfile` **-7.3%**.
- Zero new crate dependencies (17 Windows crates / 18 total in `Cargo.lock`).
- Windows x64 Dist (`BUILD_STD=1`, nightly `6c709eb42`): **1,892,352 B** (1.80 MiB, +9.7 KB vs `v1.0.7`); Windows x64 Stable MSVC Release: **2,227,200 B** (2.12 MiB).

### Verification
- Added `v107_6234198_audit_regressions` (including `#[cfg(unix)]` cases) in [tests/compat_regressions.rs](tests/compat_regressions.rs).
- **74/74** Rust unit & black-box tests (`cargo test --release --locked`, 47 unit + 27 integration), **181/181** `jq`, **30/30** Windows special, **5/5** standby, **908/908** `compat-edge --suite all` & **886/886** `--no-inproc` (**0 regressions** vs `main` baseline, Dist == Stable 908/908 parity), **772/785** WinSuite (`new_fail: 0`), **462/490** Windows CI Conformance (460/490 local), **485/490 (99.0%)** Linux Conformance vs GNU Bash, and **38/38** unpacked MCP self-tests.

## [1.0.7] - 2026-12-15

### Performance
- **Directory enumeration fast paths (`src/applets/fs_ops.rs`, `src/applets/find.rs`)**:
  - `ls`: added plain-listing fast path (zero `PathBuf` allocations and zero `symlink_metadata` syscalls); reused `DirEntry::file_type()` and Windows `DirEntry::metadata()` (`WIN32_FIND_DATAW`) cached in `LsEntry` across long formatting and block totals.
  - `find`: reused `DirEntry::file_type()` for `-type` and directory traversal, conditionally cached Windows `DirEntry::metadata()` only when `expr_needs_meta()` requires attributes (`-size`/`-mtime`/`-printf`), and reused DFS path buffers.
  - `du`: cached Windows `DirEntry::metadata()` during walk and inline-accumulated hidden leaf entries without sorting when `depth >= max_depth`.
  - Added reproducible benchmark script [bench/dir_enum_bench.py](bench/dir_enum_bench.py).
  - Paired A/B benchmarks on 3,000-file trees (`v1.0.7` Dist vs `v1.0.6` Dist & Git Bash): `ls` **9.09×** (289.9 → 31.9 ms, 0.20× of Git Bash), `ls -l` **8.37×** (301.1 → 36.0 ms, 0.05×), `ls -F` **10.37×** (314.0 → 30.3 ms, 0.05×), `ls -lt` **8.48×** (242.3 → 28.6 ms), `ls -R` **7.99×** (251.6 → 31.5 ms), `find -type f` **9.28×** (224.3 → 24.2 ms, 0.16×), `find -type f -size +0c` **12.91×** (317.2 → 24.6 ms, 0.05×), `du -s` **6.83×** (144.3 → 21.1 ms, 0.05×).

### Fixed
- **`7e49830` regression (`src/applets/find.rs`)**:
  - Switched `find -regex` matching to `regex::bytes::Regex` so `LC_ALL=C find ... -regex '.*'` no longer fails regex compilation under `(?-u)`.
- **Shell & builtins (`src/builtins.rs`, `src/expand.rs`, `src/shell.rs`)**:
  - `cd` / `pushd` / `popd` / `dirs` (FL-01): added `-L`/`-P`/`-e`/`-@`/`--`, `CDPATH`, `OLDPWD` guard when `PWD` is unset, and full Bash stack semantics (`-n`, `+N`/`-N`, literal `-n` push, swap-before-cd, `~` shortening).
  - `IFS` word splitting (FL-07): fixed splitting of unquoted literals inside `${v:-...}`/`${v:+...}` while preserving quoted/escaped segments, and aligned unquoted `$@`/`$*`/`${a[@]}`/`${a[*]}` `IFS[0]` joining and leading-whitespace absorption with Bash.
  - `read` (FL-08): bypassed whitespace fast path when `IFS` contains non-whitespace delimiters, stripped a single trailing non-whitespace `IFS` delimiter on the last variable when no surplus fields exist, and preserved backslash escapes for `read -a`.
  - Parameter `@` transforms (FL-09): returned unset state for unset vars, emitted per-byte UTF-8 octal for control chars in `@Q`, honored `C` locale in `@U`/`@L`/`@u`/case-mod, restricted `@k`/`@K` key-value formatting to whole arrays, and aligned `@A`/`@a` on positional params, empty assoc arrays, and declared-unset arrays.
  - `printf` (FL-11): strict option parsing (`-v`/`--` only, unknown options return 2), separated signed/unsigned/float/hex-float parsing (`strtoimax`/`strtoumax`/`strtod`) with partial output + exit status 1, preserved `-0.0`, C-locale char constants, and missing hex/unicode digit warnings.
  - POSIX special builtins & `umask`/`ulimit`: persisted prefix assignments on special builtins under `set -o posix` (including `export`/`readonly` decl-assigns) and aborted on missing `.` targets; added symbolic `umask` (`u=rwx,g=rx,o=`) and real Unix `getrlimit`/`setrlimit` for `ulimit`.
- **Built-in applets (`src/applets/{text,fs_ops,grep,sys_ops,diff,small,mod}.rs`, `src/fast.rs`)**:
  - `shuf` (FL-02), `tr` (FL-03, incl. `[=c=]` and octal overflow), `cut` (FL-04, NUL `-d ''`/`--output-delimiter=''` and strict validation), `grep` (FL-05, strip `\r` only on Windows text mode), `mktemp` (FL-06), `env` / `printenv` (FL-10, `--` assignments, bundled flags, `-C`/`-0` validation, temp-assign passthrough).
  - `seq` (FL-12): exact scaled `i128` decimal path (values beyond `i64::MAX` / `2^53`, scientific notation, exact endpoints), hex floats, `-w` width calculation, strict `-f` validation.
  - `expr` (FL-13): arbitrary-precision integer arithmetic, `00`/`-00` falsiness, short-circuit `|`/`&` with syntax-checked skipped RHS, locale-aware string ops, and a dedicated POSIX BRE leftmost-longest matcher with `\1`..`\9` backreferences.
  - `wc` (FL-14): control/NUL word characters, chunk-safe GNU Unicode whitespace classification, `--total=auto|always|only|never`, `--files0-from=F`.
  - `basename` / `dirname` (FL-15): strict option stop (`+as:z`), bundled `-zs.txt`, `POSIXLY_CORRECT` handling.
  - Prior `f938ce1` sweep: raw-byte `diff`, directory-safe `cmp` with hex/repeated `-i`/`-n` and dual-stdin `- -`, validated symbolic/octal `mkdir -m` and `rmdir -pv`, directory/`TZ`/`-r`/`-t` `touch`, Unix sparse-block & inode-dedup `du` with `DU_BLOCK_SIZE`/`BLOCK_SIZE`/`BLOCKSIZE`, `tee` write/flush & `-p`/SIGPIPE handling, `base64 -d` non-zero padding rejection, `comm` NUL/conflicting `--output-delimiter`, and `od` `-tf4`/`-tf8`/`-a`/`z`/LCM width/hex `-j`.

### Binary Size & Dependencies
- Zero new crate dependencies (17 Windows crates / 18 total in `Cargo.lock`).
- Windows x64 Dist (`BUILD_STD=1`, nightly `995a63205`): **1,882,624 B** (1.80 MiB, +78.3 KB vs `v1.0.6`); Windows x64 Stable MSVC Release: **2,215,936 B** (2.11 MiB).

### Verification
- Added `v106_f938ce1_compat_regressions` in [tests/compat_regressions.rs](tests/compat_regressions.rs).
- **73/73** Rust unit & black-box tests (`cargo test --release --locked`, 47 unit + 26 integration), **181/181** `jq`, **30/30** Windows special, **5/5** standby, **908/908** `compat-edge --suite all` & **886/886** `--no-inproc` (**0 regressions** vs `main` baseline), **460/490** Windows Conformance, **485/490 (99.0%)** Linux Conformance vs GNU Bash, and **38/38** unpacked MCP self-tests.

## [1.0.6] - 2026-12-14

### Fixed
- **Deep shell & expansion compatibility (`src/shell.rs`, `src/parser.rs`, `src/expand.rs`, `src/arith.rs`, `src/builtins.rs`)**:
  - Resolved all **61/61** double-reference-confirmed diffs from the 200 new deep edge cases (`deep-*`), covering dynamic/moved fd propagation (`>&-`/`{fd}>&-`), `set -u` exit semantics (`-u` 127 vs `-eu` 1), `trap RETURN`/`ERR` across `source`/subshells/pipelines, RHS-before-LHS arithmetic assignment & nameref subscript side effects, `${v@A}`/`${v@K}`/`${v@P}`, `shopt -s nocasematch` parameter substitutions, `read` negative/invalid `-n`/`-N` validation, `extglob` stripping, `<<-` heredoc tab-stripping with line continuations, and prefix temporary assignments (`K=v M=$K env`, `K=v export K`).
  - Fixed `printf` precision/format edge cases (`%.*s` with negative precision, `%#08x`, `%.0d`, `%#.0o`, `%b` octal escapes), `diff -wB`/`-bB` blank-line whitespace handling, and `test -e ''`.
- **Built-in `jq`, `awk`, `date`, `tr`/`wc`/`od`/`cmp`/`comm` (`src/applets/*`)**:
  - `jq`: exact decimal comparison for large integer literals (`1000000000000000001 == 1000000000000000000`), `1e309 * 0 -> null`, `i128` modulo precision, `null | has(...)`, multi-target `|= empty`, `from_entries` `Value` key, and multi-file error continuation.
  - `awk` / `date`: 3-arg `match(..., arr)` start/length, 4-arg `split(..., sep)`, `FPAT`, `FIELDWIDTHS`; GNU `date` negative fractional `@` epochs, DST spring-forward gap rejection, IANA `TZ` transitions, ISO `%G/%g/%V`, `%U`/`%W`, `%3N`/`%0e`/`%c`, and `--rfc-3339`.
  - `tr` extra-operand validation, `wc -m -L` UTF-8 display width, `od -j` past-EOF rejection, `cmp -i` skip offsets, and `comm` unsorted-input status.
- **10-module downstream applet compatibility sweep (`src/applets/{text,sed,sums,find,fs_ops}.rs`, `src/pattern.rs`, `src/fast.rs`)**:
  - `head` / `tail`: exact bounded fd reads for `head -c` (no pipe over-read), saturating oversized counts to `u64::MAX`, obsolete `-2q`/`-2c` count forms.
  - `cat` / `tac` / `fold`: unified cross-file `cat` state (`-n`/`-b`/`-s`/`-E` showing CRLF as `^M$` even without `-v`); `tac -s ''` (NUL separator), right-to-left overlapping separator search, and missing `-s` arg rejection; `fold -b` control handling and `-w 1` column wrap.
  - `uniq`: GNU 3-boolean output model (`-du`/`-Du`/`-cD`), `--all-repeated[=none|prepend|separate]`, `--group[=separate|prepend|append|both]`, UTF-8 char stepping for `-w`/`-s` vs `LC_ALL=C`, `-z -f` newline field separator, long-option and extra-operand validation.
  - `paste` / `nl`: `paste -d` `\r`/`\b`/`\f`/`\v` escapes, trailing-`\` rejection, and `-s` missing-file continuation; `nl` logical page sections (`\:\:\:`/`\:\:`/`\:`, `-p`, `-h`/`-f`/`-d`/`-l`) and strict option validation.
  - `sed`: reject 2-address `q`/`Q`, fix `Addr::Last` EOF range closing (`1,$c`/`$,$c` vs unclosed `/a/,/b/c`), `N` skipping range bounds, `q` trailing separator, and `-s` cross-file unterminated state.
  - `md5sum` / `sha256sum`: reject conflicting check/generate flags, `\`, `\n`, `\r` filename escaping/unescaping, BSD `--tag` `-c` verification, blank & `#` comment lines under `--strict`, and stderr open errors under `--status`.
  - `find` / `ls` / `realpath`: real Unix `ctime`, signed future ages (`-mmin -0`/`-mtime 0`), strict `-size`/`-type`/`-xtype`, default Emacs `-regex` + `-regextype`, `LC_ALL=C` POSIX classes, gnulib `%f`; `ls` last-sort-wins (`-tS`/`-St`), order-independent `-ul`/`-lu`, `-v` version sort, `--group-directories-first` with `-r`, `-F dirlink`, `-L`/`-lL` broken symlinks, `POSIXLY_CORRECT` 512-byte blocks; `realpath` 3-way canonicalization (`AllButLast`/`Existing`/`Missing`), `-se`, and strict `--relative-to`/`--relative-base` validation.

### Performance & Binary Size
- Deduplicated cold error/formatting paths across shell core and applets, unified `head`/`tail` option parsing, added fast slice copy in `cat` and single-syscall `canonicalize` fast path in `realpath`.
- Zero new dependencies (17 Windows crates / 18 total in `Cargo.lock`). Windows x64 Dist (`BUILD_STD=1`) is **1,804,288 B** (−1,024 B vs v1.0.5); Stable Release is **2,258,432 B** (−8,704 B vs v1.0.5).
- Paired A/B benchmarks vs v1.0.5 Dist are neutral to faster across core shell and touched applets (`tac` −27.1%, `nl` −5.0%, `cat` −5.4%, `arith_loop` −3.2%, `redirect` −6.1%, `read_chars` −7.8%, `realpath` −1.4%).

### Verification
- Expanded [tests/compat-edge](tests/compat-edge/README.md) to **908 cases / 2,680 runs** (`+200` deep cases + 10 downstream focused suites + 24 focused `jq` cases): 0 confirmed diffs on all 502 extended cases (`61 → 0`), 58/61 resolved in first downstream round, 10/10 modules verified in second downstream round (396/396 matrix groups, 0 regressions).
- 72/72 Rust unit & black-box tests (`cargo test --release --locked`), 5/5 standby, 181/181 jq, 30/30 Windows special, 460/490 Conformance, 772/785 WinSuite, 38/38 unpacked MCP self-tests.

## [1.0.5] - 2026-12-13

### Fixed
- **Redirections and noclobber (`src/shell.rs`, `src/parser.rs`)**: enforce `set -C` (`noclobber`) on `&>` / `>&` redirections; reject unsupported dynamic file descriptor assignments (`exec {fd}>file`) before creating or truncating targets; fix fd-move (`>&-` / `{fd}>&-`) propagation across lists and subshells.
- **`lastpipe` and control flow (`src/shell.rs`, `src/builtins.rs`)**: propagate `exit`, `return`, `break`, `continue`, `EXIT`/`ERR` traps, and `getopts` state cleanly from `lastpipe` final stages and sourced scripts.
- **Typed arrays, compound append & expansion (`src/shell.rs`, `src/expand.rs`, `src/builtins.rs`)**: fix v1.0.4 regression where `m+=([k]+=B [next]=C)` on associative arrays dropped subsequent keys; honor `-i`/`-u`/`-l` attributes on indexed and associative array elements, `read`, and `printf -v`; fix empty array parameter expansion, `local -I`, `export -n` on locals, `extglob` replacements, and `[[ -v 'm[$k]' ]]`.
- **NUL bytes and text applets (`src/builtins.rs`, `src/applets/*`)**: preserve NUL-byte counting and stream position in `read -n/-N`; fix `base64 -d` strict validation of incomplete/corrupt input; align `grep`, `sed -z`, `awk` regex `RS`/`RT`, `sort -n` signed numbers, `cut -b` overlapping ranges, and `cmp` exit/output edge cases with GNU tools.

### Performance & Binary Size
- **Shell & pipeline engine (`src/shell.rs`, `src/arith.rs`, `src/builtins.rs`)**: increase Windows anonymous pipe buffers to 256 KiB; add `Value::Int(i64)` and compiled `for (( ))` arithmetic expressions with `FxHashMap` parse cache; fuse common stateless 2-stage pipelines (`cat <file> | grep/egrep/fgrep`, `sort | head -n K`) without spawning extra threads or pipes; use `memchr` in `read`.
- **Built-in applets (`src/applets/text.rs`, `grep.rs`, `awk.rs`, `sed.rs`, `sums.rs`)**:
  - `sort`: 16-byte 8-byte-prefix-packed `PlainRec`, multi-core `std::thread::scope` parallel merge sort, and zero-allocation streaming top-K max-heap for `sort | head` (up to **12.8×** faster on 200k-line `sort | head -n 5`, **4.1×** faster on full 200k-line `sort`).
  - `grep`: 256 KiB whole-buffer SIMD `memmem`/regex scanning and deterministic multi-file parallel scanning for `grep -rn` (**2.5×–3.6×** faster on 50 MiB logs and 500-file trees; `cat | grep -c` **3.2×** faster).
  - `awk` / `sed` / `base64` / `wc` / `sha256sum`: zero-alloc single-byte `RS` reading and lazy field slicing in `awk` (**2.6×**); chunked `memmem` literal `s///g` in `sed` (**2.4×**); single-pass streaming `base64` encoder (**2.7×**); $O(1)$ `wc -c` stat + SIMD `wc -l` (**3.2×–6.8×**); 256 KiB read buffer + `opt-level = 3` on `sha2` (**2.0×**).
  - Reversed the v1.0.4 `pipeline_12` (+1.5%) and `standby_mix` (+0.9%) regressions to **−45.9%** and **−8.3%**.
- **Smaller binary with fewer dependencies**: disabled default features on `md-5`/`sha2` (removing `const-oid`; 17 Windows crates total), shared a non-generic `compact_sort` for cold metadata sorts, and eliminated dead AST `PartialEq`/`Clone` and remaining SipHash maps. Dist binary is **1,805,312 B** (−512 B vs v1.0.4); Stable Release is **2,267,136 B** (−43,520 B vs v1.0.4).

### Verification
- Expanded [tests/compat-edge](tests/compat-edge/README.md) with 302 extended edge cases (708 total across `cases.txt` + `extended.txt`, 0 confirmed diffs on the 302 extended cases; base diffs reduced from 9 to 8 after fixing `exec {fd}>file`).
- 68/68 Rust unit & black-box tests, 5/5 standby, 181/181 jq, 30/30 Windows special, 19/19 randomized sort + 7/7 100k parallel sort checks, 460/490 Conformance, 772/785 WinSuite.

## [1.0.4] - 2026-12-12

### Fixed
- **Shell invocation and redirection**: `-n` checks syntax without running commands or creating files. Handle combined flags, `--`, `-s`, and invalid options consistently. Reject ambiguous redirections, including `$(<file)` with a multi-field target, before opening a file.
- **Execution and scope**: correct `errexit` and `ERR` trap propagation, `BASH_SUBSHELL`, trace output descriptors, `local -`, `declare -g`, temporary assignments, and `wait -n -p`. Subshells no longer consume their parent's jobs.
- **Expansion and input**: preserve empty quoted fields during IFS splitting, handle sparse arrays and name references to array elements, and respect case attributes. `read -n/-N` counts UTF-8 characters. `mapfile` and `readarray` handle callbacks, custom delimiters, offsets and limited reads without consuming later records.
- **Text tools**: distinguish NUL-delimited records (`grep -z`) from NUL-terminated filenames (`-Z`); fix match limits, context and status. Correct `sed` zero-address ranges, `sort -V` and multi-key ties, and `head`, `tail` and `wc` handling of zero counts, missing files, directories and shared input.

### Performance
- Avoid copying whole arrays for common queries and updates. Batch unrestricted `mapfile` reads, reuse sort keys and reduce redundant command lookup and file handling. No new dependencies.

### Verification and limits
- Added 17 black-box Rust tests and a [406-case differential suite](tests/compat-edge/README.md) covering script files, `-c`, standby and CLI options. Against Git for Windows Bash 5.3.15, the number of cases with differing exit status, stdout or final files fell from 179 in v1.0.3 to 9. Another 24 differ only in stderr bytes. These are selected cases, not a general compatibility rate.
- **Known differences**: avoid `exec {fd}>file` (the target can be truncated before the unsupported command fails). A later syntax error can prevent earlier lines from executing. Alias expansion, shared script stdin, CRLF, read timeouts, POSIX longest matches and non-BMP characters also have differences from the reference.

## [1.0.3] - 2026-12-05

### Fixed
- **`umask` in a subshell now applies to what the subshell creates (`src/umask.rs`, `src/builtins.rs`, `src/shell.rs`, `src/expand.rs`, applets)**: flash-sh runs subshells on threads, so a subshell's `umask` was only recorded and never applied: `(umask 077; touch f)` made a `644` file and `(umask 077; sh -c umask)` printed `0022`, while bash gives `600` and `0077`. Each subshell (`( … )`, `$( … )`, pipeline stages, `&` jobs, `>(…)` consumers) now keeps its mask on its own thread and applies it to redirection targets, `touch`, `mkdir` (every directory `-p` creates), `cp`, `tee`, `sort -o`, `sed w`, awk `>` / `>>`, and to the processes it starts. The process mask is still changed only by the main shell, so nothing leaks into the parent or into other subshells.
- **`cp` file modes (`src/applets/fs_ops.rs`)**: a new file gets the source's mode less the umask, and an existing destination keeps its own mode, as with GNU cp (before, both got the source's mode as is, e.g. `umask 077; cp f g` made a `644` copy).
- **Applet options (`src/applets/*`)**: unknown or unimplemented options are implemented or rejected instead of silently ignored (`find` permission tests, `rm` / `cp` / `mv -i`, `touch -h`, `ln -r` / `-n`, and others); `find -printf %k` reports allocated blocks; `ls -l` shows real owner and group names (lookups are serialized); `grep -u`, `realpath -L`, `find -xdev` and `rm --one-file-system` work. In a 510-case comparison against GNU coreutils, identical results went from 407 to 414.
- **`umask` no longer leaks out of a subshell** into the parent shell's process mask.

### Performance
- **`grep` with literal patterns is about 30% faster** (2 million lines, median of 9: `grep -c 7` 180.3 → 123.6 ms, `seq | grep -c 7` 141.5 → 100.3 ms), with output identical to GNU grep.

## [1.0.2] - 2026-12-05

### Security
- **Fixed: `${!x}` indirect expansion executed code in every released version up to and including v1.0.1.** In flash-sh 0.1.9 (the version in this repository's first commit and the one bundled in dsh-flash-presets 0.3.4 on npm; verified), v1.0.0 and v1.0.1 the *value* of `x` was parsed and run as shell code, so e.g. `x='a}$(touch /tmp/PWNED)${b'; echo "${!x}"` ran `touch`. Builds older than 0.1.9 are not in this repository and were not tested, but most likely carry the same code and are affected too. A `flash-sh --version` of 0.1.9 does **not** mean you are safe. Anyone who lets untrusted text reach a variable used with `${!x}` should upgrade to 1.0.2. Details of the fix follow.
- **`${!x}` indirect expansion no longer runs code (`src/expand.rs`, `src/parser.rs`)**: the value of `x` was spliced into `"${...}"` and parsed as a script, so `x='a}$(cmd)${b'` ran `cmd`. The target is now checked like bash's valid-name test: a variable name, `name[@]` / `name[*]`, `name[SUB]`, a positional number, or a special parameter (`@ * # ? - $ !`). A target that is not one of these shapes fails with `<value>: invalid variable name` (exit 1) and nothing runs; a well-formed `name[SUB]` whose subscript is not valid arithmetic (`a[$y]` with `y='$(cmd)'`) fails with the arithmetic error instead. `unset x; ${!x}` now reports `x: invalid indirect expansion` like bash 5. A subscript is read as one word and may use `$name`, `${name}`, `${name[i]}`, `${#name}`, `$((...))`, `$[...]`, `~` and quotes; `$(...)`, backquotes, process substitution and expansion operators inside it are refused (bash would run them). `${!@}` / `${!*}` now join the positional parameters with a space and check the result as one name (`set -- a b; ${!@}` is `a b: invalid variable name`, as in bash); before, the joined text was parsed as code. `${!prefix*}`, `${!prefix@}`, `${!arr[@]}`, `${!arr[*]}` are unchanged.
- **`${!x}` subscripts are evaluated read-only (`src/arith.rs`, `src/expand.rs`)** — *stricter than bash*: the subscript of an indirect target may not assign. `=`, `+=` and the other compound assignments, `++` and `--` fail with `assignment not allowed in an indirect expansion subscript` (exit 1) and nothing is written, also when the assignment is reached through a variable's value (`x='a[i]'` with `i='PATH=7'`) or a nested `$((...))` / `${a[...]}`. bash performs these assignments (`x='a[PATH=0]'; : "${!x}"` sets `PATH=0`), so the variable written would come from data. Arithmetic gains a read-only evaluation mode for this; subscripts written in the script itself (`${a[n++]}`, `${!x[n++]}`) are unchanged.

### Fixed
- **`${!ref}` on a nameref (`src/expand.rs`)**: expands to the name the reference points at, following a chain to its end (`v=hello; declare -n r=v; echo "${!r}"` prints `v`), like bash 5.2; `local -n` too. Before it gave the target's value or failed with `invalid variable name`.
- **`set -u` and `${!x}` (`src/expand.rs`)**: an unset positional target (`${!1}` with no arguments), `${!@}` / `${!*}` with no arguments, and an unset target variable or element now fail with bash's `!1: unbound variable` / `!x: unbound variable` (exit 127 for `-c`, 1 for a script file, as other `set -u` errors). Before, `${!1}` and `${!@}` expanded to nothing and the message named the target (`nosuch: unbound variable`).
- **Bad array subscripts no longer pick a default element (`src/builtins.rs`, `src/shell.rs`, `src/expand.rs`)**: `unset 'a[SUB]'`, `printf -v 'a[SUB]'` and `read 'a[SUB]'` evaluate `SUB` like an assignment (with `$i` / `${i}` / `$((...))` expanded first) instead of falling back to the last element (`unset`) or element 0 (`printf -v`) when it did not evaluate; `read 'a[1]'` now assigns the element instead of creating a variable named `a[1]`, and `printf -v 'h[$k]'` uses the value of `$k` as the key. An arithmetic error ends the script with status 1 like bash; a subscript that would run a command (`a[$(cmd)]`, backquotes) prints `a[...]: bad array subscript` and fails with status 1 (*stricter than bash*, which runs it). A negative index before the first element is `a[-9]: bad array subscript` everywhere (`a[-9]=x` and `declare 'a[-9]=x'` fail, `a=([-9]=x)` reports it and skips the element as bash 5.2 does (bash 5.3 ends the script there), `unset 'a[-9]'` and `printf -v` / `read` fail with status 1, `(( a[-9]=1 ))` is an arithmetic error) instead of writing or deleting element 0. `unset 'a[@]'` empties the array (it stays declared, as in bash) instead of deleting its last element; `unset 'a[]'` does nothing; unsetting an element of a readonly array fails. `[[ -v 'a[SUB]' ]]` / `test -v 'a[SUB]'` evaluate `SUB` as arithmetic like bash (`a[1+1]`, `a[-1]`, `a[@]`) instead of accepting only a literal number. `printf -v`, `read`, `read -a`, `mapfile` and `getopts` reject names that are not valid identifiers (`not a valid identifier`) instead of creating them.
- **`>(cmd)` no longer hangs a pipeline or a command substitution (`src/shell.rs`, `src/expand.rs`)**: an output process substitution's consumer used to run only when flash-sh exited, while still holding the pipe it was expanded in, so `x=$(echo hi > >(cat))`, `echo hi > >(cat) | wc -l` and `echo x | tee >(cat >/dev/null) | cat` waited until `--timeout` killed them. Each consumer now runs (with the file as its stdin) as soon as the command that wrote the file is done; inside a function in a pipeline its output is no longer lost. A bare `exec >(cmd)` / `exec 2> >(cmd)` keeps its consumer until the shell (or the subshell, pipeline stage, command substitution or background job it is in) ends. This also fixes `exec > >(tee log)` losing everything printed after the first external command (the old code ran every pending consumer, including the `exec` one, after any external command). The consumer still runs after the writer instead of alongside it, so its output comes after the writer's (bash's order is not fixed).
- **`/dev/stdout`, `/dev/stderr`, `/dev/stdin` and `/dev/fd/N` in redirections are the shell's current descriptors (`src/shell.rs`)**: `{ echo x >/dev/stdout; } >f` writes to f, `x=$(echo y >/dev/stdout)` captures y and `echo e >/dev/stderr 2>/dev/null` prints nothing, as in bash. Before, `/dev/stdout` and `/dev/stderr` were the descriptors flash-sh was started with, so such output escaped redirections and `$(...)`; `/dev/stdin` and `/dev/fd/N` did not exist on Windows.
- **`rm` refuses `.` and `..` and, with `-r`, the root (`src/applets/fs_ops.rs`)**: like GNU rm, `rm -rf .`, `rm -rf ..`, `rm -r dir/.` print `refusing to remove '.' or '..' directory` and remove nothing (before, `rm -rf .` emptied the current directory and `rm -rf ..` the parent, the current one included, and only then reported an error), and `rm -r /` (also `/tmp/..`, `C:\`, `/c` on Windows) needs `--no-preserve-root`.
- **`cp -r` / `mv` into the directory itself (`src/applets/fs_ops.rs`)**: `cp -r a a/b` and `mv a a/b` fail with GNU's `cannot copy a directory, 'a', into itself` / `cannot move 'a' to a subdirectory of itself` instead of copying the tree into itself until descriptors or path length ran out (about a thousand nested directories left behind; `mv` fell back to that copy when the rename failed). Following symbolic links, a link back to a directory being copied is `cannot copy cyclic symbolic link`. `rm -r` and `cp -r` read each directory fully before descending, so deep trees no longer run out of open files.
- **`cp -r` copies symbolic links as links (`src/applets/fs_ops.rs`)**: as in GNU cp, recursive copies no longer follow links unless `-L` / `-H` / `--dereference` is given (before, a link to `..` or `/` inside the tree copied what it pointed at).
- **`seq` with a step below the numbers' precision (`src/applets/text.rs`)**: `seq 1e18 1e18` printed the same number a hundred million times; it now stops when the next value would not change.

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
