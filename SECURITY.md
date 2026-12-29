# Security Policy

## Scope & Execution Boundary

`flash-sh` is a non-interactive Bash-compatible shell interpreter. It executes the commands passed to it with the permissions of the invoking user and **is not an OS sandbox**.

Built-in safety mechanisms provided by `flash-sh`:
- **Process-tree cleanup (Windows Job Objects / Unix process groups)**: `--timeout`, Ctrl+C, or parent process termination cleans up the entire child/grandchild process tree so timed-out commands do not leave orphaned background processes.
- **One request per pre-warmed process.** After `FSHR`, a worker accepts one execution frame (`FSH1`) or one [static check](docs/standby.md) (`FSC1`). Execution redirects command stdin to `NUL` / `/dev/null`. Static checks require an exact frame ending at EOF and exit before applying any execution context. The host must treat missing or invalid reports, timeouts and unsupported protocols as failed checks. Never retry static checks as execution requests.
- **Static, fail-closed read-only & AST inspection (`--check=read-only [--json]`, `--inspect`)**: parses a script with `flash-sh`'s own parser **without executing anything** (skipping `BASH_ENV` and all side effects) and fails closed on output redirections, dynamic expansions (`$`/`$(...)`/`<(...)`/`~`), subshells, assignments, loops, and any command/flag outside the static read-only allowlist. This is an **advisory static classifier** for upper-layer guards/approvers to avoid parser drift — it is **not** an OS sandbox and intentionally does not provide runtime `--mode workspace-write` confinement (which belongs in OS-level sandboxing).
- **Minimal binary attack surface**: the Windows x64 release links only 17 permissive Rust crates (18 total in `Cargo.lock`, including Unix-only `libc`) and standard Windows system DLLs (no network libraries, no MinGW runtime DLLs), and strips build-host paths via `--remap-path-prefix`.

Command approval classification (`approval: "sandboxed"` fail-closed rules, workspace boundary checks, and host tool integration) lives in the JS plugin layer at [LarryE135/dsh-flash-presets](https://github.com/LarryE135/dsh-flash-presets/blob/main/SECURITY.md).

## Reporting a Vulnerability

If you discover a security issue in `flash-sh` (such as Job Object escape, `--standby` frame parsing / stdin leakage, memory safety bugs, or parser/applet denial-of-service):

1. Please avoid disclosing exploit details publicly before a fix is available.
2. Report privately via GitHub Security Advisories on this repository (`Security` → `Report a vulnerability`), or open a minimal issue requesting a private channel if advisories are unavailable.
3. Include the `flash-sh --version` output, OS/architecture, minimal reproduction command, and expected vs. actual behavior.
