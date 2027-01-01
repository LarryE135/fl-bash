//! flash-sh: a small Bash-compatible shell for non-interactive use (AI tool calls), Windows first.
mod applets;
mod arith;
mod ast;
mod builtins;
mod check;
mod expand;
mod fast;
mod jobs;
mod parser;
mod path;
mod pattern;
mod proc;
mod shell;
mod timeout;
mod umask;

#[cfg(test)]
mod tests;

use shell::{Flow, Io, Shell};

const TIMEOUT_TOKEN_ENV: &str = "FLASH_SH_TIMEOUT_TOKEN";

const HELP: &str = "flash-sh - Bash-compatible shell (non-interactive)

usage:
  flash-sh [options] -c 'script' [name [args...]]
  flash-sh [options] script.sh [args...]
  flash-sh [options] < script.sh        (script read from stdin)

options:
  -c SCRIPT          run SCRIPT
  -s                 read the script from stdin
  -n                 check syntax without executing
  -e -u -x           set -e / set -u / set -x
  -O OPTION          shopt -s OPTION
  -o OPTION          set -o OPTION (e.g. pipefail)
  --timeout SECS     kill the whole process tree after SECS seconds, exit 124
  --check=read-only  statically verify script is read-only without executing (0=safe, 1=denied, 2=error)
  --inspect          statically inspect script AST and print JSON summary without executing
  --json             emit JSON output for --check=read-only
  --standby          accept one FSH1 execution or FSC1 static check over pipes
  --applets          list built-in commands (coreutils/grep/sed/find/xargs)
  --version          print version
";

#[cfg(windows)]
fn stdin_is_closed() -> bool {
    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows_sys::Win32::System::Console::{GetStdHandle, STD_INPUT_HANDLE};
    unsafe { GetStdHandle(STD_INPUT_HANDLE) == INVALID_HANDLE_VALUE }
}

fn run_applet(argv: Vec<String>, extra_fds: Option<&str>) -> i32 {
    // Rust represents INVALID_HANDLE_VALUE as a null Stdin handle and can
    // clone it successfully. Restore the shell's closed fd before dispatch.
    #[cfg(windows)]
    if stdin_is_closed() && fast::is_stateless_applet(&argv[0], &argv[1..]) {
        let mut io = Io::from_std();
        io.fds[0] = None;
        io.adopt_inherited_extra_fds(extra_fds);
        let cwd = std::env::current_dir().unwrap_or_default();
        let ctx = applets::env_applet_ctx(applets::xargs::context_name(&argv));
        return fast::try_run_stateless(&argv, &cwd, ctx.as_deref(), &io).unwrap_or(1);
    }
    applets::run(argv, extra_fds)
}

fn main() {
    let timeout_token = std::env::var(TIMEOUT_TOKEN_ENV).ok();
    std::env::remove_var(TIMEOUT_TOKEN_ENV);
    proc::hide_own_console_if_noninteractive();
    let applet = std::env::var_os("FLASH_SH_APPLET").is_some();
    let inherited_encoded = applet || std::env::var_os("FLASH_SH_ENCODED").is_some();
    let inherited_extra_fds = std::env::var("FLASH_SH_EXTRA_FDS").ok();
    std::env::remove_var("FLASH_SH_ENCODED");
    std::env::remove_var("FLASH_SH_EXTRA_FDS");
    let mut args = std::env::args_os().map(|os| shell::encode_os_str(&os, inherited_encoded));
    let argv0 = args.next().unwrap_or_default();
    let base = argv0.rsplit(['/', '\\']).next().unwrap_or("").trim_end_matches(".exe");
    // Multi-call mode: FLASH_SH_APPLET passes the name as the first argument.
    if applet || (base != "flash-sh" && applets::has(base)) {
        std::env::remove_var("FLASH_SH_APPLET");
        shell::INHERITED_ENCODED.store(inherited_encoded, std::sync::atomic::Ordering::Relaxed);
        proc::applet_init();
        let mut argv: Vec<_> = args.collect();
        if !applet {
            argv.insert(0, base.to_owned());
        } else if argv.is_empty() {
            eprintln!("flash-sh: applet name missing");
            std::process::exit(2);
        }
        #[cfg(windows)]
        let _tmp = {
            let cwd = std::env::current_dir().unwrap_or_default();
            let scoped = std::env::var("FLASH_SH_TEMP_OVERRIDE").ok();
            std::env::remove_var("FLASH_SH_TEMP_OVERRIDE");
            // GetTempPathW can return an invalid path for a defined but empty TMP,
            // including while resolving a scoped /tmp path. Lookups ignore case.
            for key in path::TEMP_VARS {
                if std::env::var_os(key).is_some_and(|v| v.is_empty()) {
                    std::env::remove_var(key);
                }
            }
            if argv[0] == "mktemp" {
                if let Some(value) = &scoped { std::env::set_var("TMPDIR", value); }
            }
            path::bind_temp(scoped.map(|v| path::resolve(&cwd, &v)).or_else(|| path::TEMP_VARS.iter().find_map(|key| {
                let value = std::env::var(key).ok()?;
                // Native TEMP/TMP are already handled by GetTempPathW.
                (!value.is_empty() && (*key == "TMPDIR" || value.starts_with('/')))
                    .then(|| path::resolve(&cwd, &value))
            })))
        };
        let code = run_applet(argv, inherited_extra_fds.as_deref());
        shell::flush_out();
        std::process::exit(code);
    }

    let mut arg = args.next();
    if arg.as_deref() == Some("--standby") && args.len() == 0 {
        run_standby();
    }
    proc::set_timeout_token(timeout_token);
    shell::INHERITED_ENCODED.store(inherited_encoded, std::sync::atomic::Ordering::Relaxed);
    proc::init();
    let mut io = Io::from_std();
    #[cfg(windows)]
    if stdin_is_closed() { io.fds[0] = None; }
    #[cfg(unix)]
    move_internal_stdio(&mut io);
    io.adopt_inherited_extra_fds(inherited_extra_fds.as_deref());
    let mut sh = Shell::new("flash-sh", vec![]);
    let mut from_stdin = false;
    let mut command = false;
    let mut timeout = None;
    let mut check_mode: Option<check::CheckMode> = None;
    let mut json_out = false;
    while let Some(a) = &arg {
        match a.as_str() {
            "--timeout" => {
                let Some(t) = args.next().and_then(|s| s.trim_end_matches('s').parse::<f64>().ok())
                    .filter(|&v| v.is_finite() && v >= 0.0) else {
                    eprintln!("flash-sh: --timeout needs a non-negative finite number of seconds");
                    std::process::exit(2);
                };
                timeout = Some(t);
            }
            "--check" => {
                let Some(m) = args.next() else {
                    eprintln!("flash-sh: --check requires a mode (supported: read-only)");
                    std::process::exit(2);
                };
                match m.as_str() {
                    "read-only" => check_mode = Some(check::CheckMode::ReadOnly),
                    "workspace-write" => {
                        eprintln!("flash-sh: --check=workspace-write is not supported; flash-sh is not an OS sandbox (enforce workspace-write via OS confinement)");
                        std::process::exit(2);
                    }
                    other => {
                        eprintln!("flash-sh: --check: unsupported mode '{}' (supported: read-only)", other);
                        std::process::exit(2);
                    }
                }
            }
            s if s.starts_with("--check=") => {
                let m = &s["--check=".len()..];
                match m {
                    "read-only" => check_mode = Some(check::CheckMode::ReadOnly),
                    "workspace-write" => {
                        eprintln!("flash-sh: --check=workspace-write is not supported; flash-sh is not an OS sandbox (enforce workspace-write via OS confinement)");
                        std::process::exit(2);
                    }
                    other => {
                        eprintln!("flash-sh: --check: unsupported mode '{}' (supported: read-only)", other);
                        std::process::exit(2);
                    }
                }
            }
            "--inspect" => {
                check_mode = Some(check::CheckMode::Inspect);
                json_out = true;
            }
            "--json" => {
                json_out = true;
            }
            "--version" => {
                println!("flash-sh {} (bash-compatible subset)", env!("CARGO_PKG_VERSION"));
                return;
            }
            "--help" => {
                print!("{}", HELP);
                return;
            }
            "--applets" => {
                println!("{}", applets::names());
                return;
            }
            "--" | "-" => {
                arg = args.next();
                break;
            }
            "--norc" | "--noprofile" | "-l" | "--login" | "-i" => {}
            "--posix" => { builtins::set_opt(&mut sh, "posix", true); }
            s if s.starts_with(['-', '+']) && s.len() > 1 => {
                let on = s.starts_with('-');
                for c in s[1..].chars() {
                    match c {
                        'c' => command = true,
                        's' => from_stdin = true,
                        // Invocation-only flags that Bash accepts in clusters (`-lc`, `-ic`).
                        // flash-sh is non-interactive and ignores login/interactive semantics.
                        'l' | 'i' => {}
                        'o' | 'O' => {
                            let Some(name) = args.next() else {
                                if c == 'O' {
                                    let flags = ["-p".into()];
                                    builtins::shopt(&mut sh, if on { &[] } else { &flags }, &io);
                                } else {
                                    let _ = builtins::set_builtin(&mut sh, &[if on { "-o" } else { "+o" }.into()], &io);
                                }
                                shell::flush_out();
                                return;
                            };
                            if c == 'O' && !name.starts_with('-') {
                                let flag = if on { "-s" } else { "-u" };
                                if builtins::shopt(&mut sh, &[flag.into(), name], &io) != 0 {
                                    shell::flush_out();
                                    std::process::exit(2);
                                }
                            } else if c == 'O' || !builtins::set_opt(&mut sh, &name, on) {
                                eprintln!("flash-sh: {}: invalid option name", name);
                                std::process::exit(2);
                            }
                        }
                        _ if !builtins::set_opt(&mut sh, c.encode_utf8(&mut [0; 4]), on) => {
                            eprintln!("flash-sh: {}: invalid option", a);
                            std::process::exit(2);
                        }
                        _ => {}
                    }
                }
            }
            _ => break,
        }
        arg = args.next();
    }
    if let Some(t) = timeout { proc::start_timeout(t); }
    if json_out && check_mode.is_none() {
        eprintln!("flash-sh: --json requires --check or --inspect");
        std::process::exit(2);
    }
    if let Some(cmode) = check_mode {
        let src = if command {
            let Some(src) = arg else {
                eprintln!("flash-sh: -c: option requires an argument");
                std::process::exit(2);
            };
            src
        } else if from_stdin || arg.is_none() {
            use std::io::Read;
            let mut buf = Vec::new();
            if let Err(e) = std::io::stdin().read_to_end(&mut buf) {
                eprintln!("flash-sh: stdin: {}", shell::io_err_text(&e));
                std::process::exit(2);
            }
            shell::encode_raw_vec(buf)
        } else {
            let script_arg = arg.unwrap();
            match std::fs::read(path::resolve(&sh.cwd, &script_arg)) {
                Ok(b) => shell::encode_raw_vec(b),
                Err(e) => {
                    eprintln!("flash-sh: {}: {}", script_arg, shell::io_err_text(&e));
                    std::process::exit(2);
                }
            }
        };
        finish_check(&src, cmode, json_out);
    }
    let mut file_top = false;
    let src = if command {
        let Some(src) = arg else {
            eprintln!("flash-sh: -c: option requires an argument");
            std::process::exit(2);
        };
        if let Some(name) = args.next() { sh.arg0 = name; }
        sh.rare.get_or_insert_with(Default::default).exec_string = Some(src.clone());
        src
    } else if from_stdin || arg.is_none() {
        shell::SCRIPT_FILE.store(true, std::sync::atomic::Ordering::Relaxed);
        sh.rare.get_or_insert_with(Default::default).from_stdin = true;
        sh.pos.extend(arg);
        sh.pos.extend(args);
        execute_stdin(sh, &mut io);
    } else {
        shell::SCRIPT_FILE.store(true, std::sync::atomic::Ordering::Relaxed);
        file_top = true;
        sh.arg0 = arg.unwrap();
        sh.call_frames.push(shell::CallFrame::Script {
            func: "main",
            source: std::sync::Arc::from(sh.arg0.as_str()),
            call_line: 0,
        });
        let script = if let Some(fd) = shell::dev_std_fd(&sh.arg0) {
            let mut buf = Vec::new();
            io.get_fd(fd).ok_or(std::io::ErrorKind::NotFound.into())
                .and_then(|f| std::io::Read::read_to_end(&mut &**f, &mut buf)).map(|_| buf)
        } else {
            let path = path::resolve(&sh.cwd, &sh.arg0);
            if path.is_dir() {
                eprintln!("flash-sh: {}: Is a directory", sh.arg0);
                std::process::exit(126);
            }
            std::fs::read(path)
        };
        match script {
            Ok(b) => shell::encode_raw_vec(b),
            Err(e) => {
                eprintln!("flash-sh: {}: {}", sh.arg0, shell::io_err_text(&e));
                std::process::exit(127);
            }
        }
    };
    sh.pos.extend(args);
    execute(sh, &src, &mut io, file_top);
}

// Io::from_std duplicates stdin/out/err into the lowest available slots.
// Keep these private copies out of the same user fd range as the self-pipe.
#[cfg(unix)]
fn move_internal_stdio(io: &mut Io) {
    use std::os::fd::{AsRawFd, FromRawFd};
    for file in io.fds[..3].iter_mut().flatten() {
        let fd = file.as_raw_fd();
        if (3..=9).contains(&fd) {
            let high = unsafe { libc::fcntl(fd, libc::F_DUPFD_CLOEXEC, 64) };
            if high >= 0 {
                *file = std::sync::Arc::new(unsafe { std::fs::File::from_raw_fd(high) });
            }
        }
    }
}

/// Both CLI and standby checks terminate here, without entering the execution path.
fn finish_check(src: &str, mode: check::CheckMode, json: bool) -> ! {
    // CLI and FSC1 accept only complete, NUL-free UTF-8 scripts.
    if src.contains('\0') || shell::has_raw_bytes(src) {
        std::process::exit(2);
    }
    let src = src.strip_prefix('\u{feff}').unwrap_or(src);
    let (rep, code) = check::analyze(src, mode);
    if json {
        use std::io::Write;
        let mut out = std::io::stdout().lock();
        if writeln!(out, "{}", rep.to_json()).and_then(|_| out.flush()).is_err() {
            std::process::exit(2);
        }
    } else if !rep.safe {
        for r in &rep.reasons {
            eprintln!("flash-sh: check({}): {}", rep.mode, r);
        }
    }
    std::process::exit(code);
}

fn run_bash_env(sh: &mut Shell, io: &mut Io) {
    if !sh.opts.posix && !sh.opts.noexec {
        if let Some(env_path) = sh.get_str("BASH_ENV").filter(|s| !s.is_empty()) {
            // BASH_ENV is a single filename, even when an expansion contains spaces.
            let mut word = match parser::parse_prompt(&env_path) {
                Ok(word) => word,
                Err(e) => {
                    eprintln!("flash-sh: BASH_ENV: {}", e.msg);
                    return;
                }
            };
            if env_path == "~" || env_path.starts_with("~/") || (path::IS_WIN && env_path.starts_with("~\\")) {
                if let Some(ast::WordPart::Lit(first)) = word.parts.first_mut() {
                    first.remove(0);
                    word.parts.insert(0, ast::WordPart::Tilde(String::new()));
                }
            }
            let Ok(env_path) = sh.expand_nosplit(&word, io) else { return };
            let p = path::resolve(&sh.cwd, &env_path);
            if let Ok(b) = std::fs::read(&p) {
                let env_src = shell::encode_raw_vec(b);
                let env_src = env_src.strip_prefix('\u{feff}').unwrap_or(&env_src);
                #[cfg(unix)]
                let saved_status = sh.status;
                sh.source_depth += 1;
                let result = sh.run_source_incremental(env_src, io, false, false, Some(&env_path));
                sh.source_depth -= 1;
                match result {
                    Ok(status) => sh.status = status,
                    // On Unix return only terminates the startup file. Keep
                    // the existing Windows CLI and standby return convention.
                    #[cfg(unix)]
                    Err(Flow::Return(_)) => sh.status = saved_status,
                    #[cfg(windows)]
                    Err(Flow::Return(status)) => sh.status = status,
                    Err(Flow::Exit(s)) => finish_execute(sh, io, s),
                    Err(_) => {}
                }
            }
        }
    }
}

fn finish_execute(sh: &mut Shell, io: &mut Io, code: i32) -> ! {
    sh.status = code;
    let code = sh.run_exit_trap(io).unwrap_or(code);
    shell::flush_out();
    sh.finish_procsub_jobs(io);
    shell::flush_procsubs();
    use std::io::Write;
    let _ = std::io::stdout().flush();
    proc::finish(code);
}

fn execute_stdin(mut sh: Shell, io: &mut Io) -> ! {
    run_bash_env(&mut sh, io);
    let code = match sh.run_stdin_stream(io) {
        Ok(s) => s,
        Err(Flow::Exit(s)) | Err(Flow::Return(s)) | Err(Flow::CmdAbort(s)) | Err(Flow::ArithAbort(s)) | Err(Flow::IntArith(s)) => s,
        Err(_) => sh.status,
    };
    finish_execute(&mut sh, io, code);
}

fn execute(mut sh: Shell, src: &str, io: &mut Io, file_top: bool) -> ! {
    run_bash_env(&mut sh, io);
    let src = src.strip_prefix('\u{feff}').unwrap_or(src);
    let code = match sh.run_source_mode(src, io, file_top) {
        Ok(s) => s,
        Err(Flow::Exit(s)) | Err(Flow::Return(s)) | Err(Flow::CmdAbort(s)) | Err(Flow::ArithAbort(s)) | Err(Flow::IntArith(s)) => s,
        Err(_) => sh.status,
    };
    finish_execute(&mut sh, io, code);
}

/// One-shot pre-warmed standby worker (`flash-sh --standby`):
/// Eliminates Windows CreateProcess + Defender PE scan latency (~30 ms) across consecutive tool
/// calls while preserving full per-command OS process isolation, Job Object tree killing, and
/// direct stdout/stderr streaming.
///
/// Protocol:
///   1) Worker initializes process/Job state and writes 4-byte readiness magic "FSHR" to stdout
///      (flushed immediately) before reading stdin. The plugin waits for "FSHR" before considering
///      the standby worker ready, guaranteeing backward compatibility with older binaries.
///   2) Parent writes one frame on stdin, then closes stdin (EOF).
///      Static check: "FSC1", u8 mode (0 = read-only, 1 = inspect), u32 LE byte length,
///      UTF-8 script (at most 1 MiB, no NUL). Return the CLI JSON and exit status.
///      Execution:
///        magic:      4 bytes "FSH1"
///        timeout_ms: u64 LE (0 = no timeout)
///        cwd:        u32 LE len + UTF-8 bytes
///        command:    u32 LE len + UTF-8 bytes
///        env_count:  u32 LE, then env_count pairs of (key: u32 len + bytes, val: u32 len + bytes)
///   3) Worker redirects command stdin (fd 0) to NUL / /dev/null before running the command.
///      Plugin tool calls are always non-interactive and never pass stdin to commands (matching
///      `stdio: ["ignore", "pipe", "pipe"]` in normal `-c` mode).
/// If stdin closes before magic arrives (idle eviction / shutdown), exits 0 silently.
fn run_standby() -> ! {
    use std::io::{Read, Write};
    proc::init();
    proc::ensure_job();

    // Emit explicit readiness handshake so parent only dispatches to verified >= 0.1.9 workers.
    {
        let mut out = std::io::stdout().lock();
        if out.write_all(b"FSHR").is_err() || out.flush().is_err() {
            std::process::exit(0);
        }
    }

    let mut stdin = std::io::stdin().lock();
    let mut magic = [0u8; 4];
    let mut got = 0usize;
    while got < 4 {
        match stdin.read(&mut magic[got..]) {
            Ok(0) => break,
            Ok(n) => got += n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => std::process::exit(2),
        }
    }
    if got == 0 {
        std::process::exit(0);
    }
    if got < 4 {
        std::process::exit(2);
    }

    const MAX_FRAME_BYTES: usize = 64 * 1024 * 1024;
    const MAX_CHECK_BYTES: usize = 1024 * 1024;
    const MAX_ENV_BYTES: usize = 4 * 1024 * 1024;
    let mut frame_rem: usize = MAX_FRAME_BYTES;
    let mut env_rem: usize = MAX_ENV_BYTES;

    let read_u32 = |r: &mut std::io::StdinLock| -> Option<u32> {
        let mut b = [0u8; 4];
        r.read_exact(&mut b).ok()?;
        Some(u32::from_le_bytes(b))
    };
    let read_u64 = |r: &mut std::io::StdinLock| -> Option<u64> {
        let mut b = [0u8; 8];
        r.read_exact(&mut b).ok()?;
        Some(u64::from_le_bytes(b))
    };
    let read_bytes = |r: &mut std::io::StdinLock, max_len: usize, budget: &mut usize, extra_budget: Option<&mut usize>| -> Option<Vec<u8>> {
        let n = read_u32(r)? as usize;
        if n > max_len || n > *budget {
            return None;
        }
        if let Some(eb) = extra_budget {
            if n > *eb {
                return None;
            }
            *eb -= n;
        }
        *budget -= n;
        // Read incrementally so a lying length prefix cannot force an upfront OOM allocation.
        let mut buf = Vec::with_capacity(n.min(64 * 1024));
        let mut taken = r.take(n as u64);
        taken.read_to_end(&mut buf).ok()?;
        if buf.len() != n {
            return None;
        }
        Some(buf)
    };
    let read_str = |r: &mut std::io::StdinLock, max_len: usize, budget: &mut usize, extra_budget: Option<&mut usize>| -> Option<String> {
        let buf = read_bytes(r, max_len, budget, extra_budget)?;
        // Only cwd and environment fields use read_str. The command is raw bytes.
        if buf.contains(&0) { return None; }
        Some(String::from_utf8_lossy(&buf).into_owned())
    };

    match &magic {
        b"FSH1" => {}
        b"FSC1" => {
            // No cwd, environment, shell initialization or execution for static requests.
            let mut mode = [0u8];
            if stdin.read_exact(&mut mode).is_err() { std::process::exit(2); }
            let mode = match mode[0] {
                0 => check::CheckMode::ReadOnly,
                1 => check::CheckMode::Inspect,
                _ => std::process::exit(2),
            };
            let Some(bytes) = read_bytes(&mut stdin, MAX_CHECK_BYTES, &mut frame_rem, None) else {
                std::process::exit(2);
            };
            // A short length must never yield a verdict for just a prefix of the script.
            if !matches!(stdin.read(&mut [0]), Ok(0)) {
                std::process::exit(2);
            }
            let src = shell::encode_raw_vec(bytes);
            finish_check(&src, mode, true);
        }
        _ => std::process::exit(2),
    }

    let Some(timeout_ms) = read_u64(&mut stdin) else { std::process::exit(2); };
    let Some(cwd) = read_str(&mut stdin, 64 * 1024, &mut frame_rem, None) else { std::process::exit(2); };
    let Some(cmd_buf) = read_bytes(&mut stdin, 64 * 1024 * 1024, &mut frame_rem, None) else { std::process::exit(2); };
    let cmd = shell::encode_raw_vec(cmd_buf);
    let Some(env_count) = read_u32(&mut stdin) else { std::process::exit(2); };
    if env_count > 65536 {
        std::process::exit(2);
    }
    let mut env_pairs: Vec<(String, String)> = Vec::with_capacity((env_count as usize).min(256));
    let mut timeout_token = None;
    for _ in 0..env_count {
        let Some(k) = read_str(&mut stdin, 64 * 1024, &mut frame_rem, Some(&mut env_rem)) else { std::process::exit(2); };
        let Some(v) = read_str(&mut stdin, 1024 * 1024, &mut frame_rem, Some(&mut env_rem)) else { std::process::exit(2); };
        let matches_key = |key: &str| if path::IS_WIN { k.eq_ignore_ascii_case(key) } else { k == key };
        if matches_key(TIMEOUT_TOKEN_ENV) {
            timeout_token = Some(v);
        } else if !matches_key("FLASH_SH_APPLET") && !matches_key("FLASH_SH_ENCODED") {
            let k = if path::IS_WIN && matches_key("TMPDIR") { "TMPDIR".into() } else { k };
            env_pairs.push((k, v));
        }
    }
    drop(stdin);
    proc::set_timeout_token(timeout_token);

    // Reconcile OS process env with parent's sanitized env (diff-only to avoid redundant syscalls).
    let cur: Vec<(String, String)> = std::env::vars().collect();
    for (ck, _) in &cur {
        if ck.is_empty() || ck.contains('=') || ck.contains('\0') {
            continue;
        }
        // SetEnvironmentVariableW preserves the spelling of an existing key.
        let keep = env_pairs.iter().any(|(nk, _)| nk == ck);
        if !keep {
            std::env::remove_var(ck);
        }
    }
    for (nk, nv) in &env_pairs {
        if nk.is_empty() || nk.contains('=') || nk.contains('\0') || nv.contains('\0') {
            continue;
        }
        let same = cur.iter().any(|(ck, cv)| ck == nk && cv == nv);
        if !same {
            std::env::set_var(nk, nv);
        }
    }
    std::env::remove_var("FLASH_SH_APPLET");
    std::env::remove_var("FLASH_SH_ENCODED");
    std::env::remove_var("FLASH_SH_EXTRA_FDS");
    shell::INHERITED_ENCODED.store(false, std::sync::atomic::Ordering::Relaxed);

    #[cfg(windows)]
    let mut exact_cwd = None;
    if !cwd.is_empty() {
        #[cfg(windows)]
        let _tmp = path::bind_temp(path::TEMP_VARS.iter().find_map(|key| {
            let (_, value) = env_pairs.iter().rev().find(|(k, v)| k.eq_ignore_ascii_case(key) && !v.is_empty())?;
            Some(std::path::PathBuf::from(path::to_native(value)))
        }));
        let base = std::env::current_dir().unwrap_or_default();
        let native_cwd = path::resolve(&base, &cwd);
        #[cfg(windows)]
        let result = {
            let mut dir = path::win_verbatim_if_trailing(native_cwd);
            // SetCurrentDirectoryW strips a single dot even with a verbatim
            // prefix and a final separator. It may silently select a sibling.
            // Validate the exact directory and use the shell's own cwd as cd does.
            if dir.components().any(|c| matches!(c, std::path::Component::Normal(s)
                if s.as_encoded_bytes().ends_with(b"."))) {
                std::fs::metadata(&dir).and_then(|m| {
                    if !m.is_dir() { return Err(std::io::ErrorKind::NotADirectory.into()); }
                    exact_cwd = Some(dir);
                    Ok(())
                })
            } else {
                if dir.as_os_str().as_encoded_bytes().ends_with(b" ") {
                    dir.as_mut_os_string().push("\\");
                }
                std::env::set_current_dir(dir)
            }
        };
        #[cfg(unix)]
        let result = std::env::set_current_dir(&native_cwd);
        if let Err(e) = result {
            eprintln!("flash-sh: {}: {}", cwd, shell::io_err_text(&e));
            std::process::exit(1);
        }
    }

    if timeout_ms > 0 {
        proc::start_timeout(timeout_ms as f64 / 1000.0);
    }

    // Redirect command stdin (fd 0) to NUL / /dev/null so the script never reads the protocol pipe.
    let mut io = Io::from_std();
    let null_path = if path::IS_WIN { "NUL" } else { "/dev/null" };
    io.fds[0] = std::fs::File::open(null_path).ok().map(std::sync::Arc::new);
    #[cfg(unix)]
    move_internal_stdio(&mut io);

    let mut sh = Shell::new("flash-sh", vec![]);
    #[cfg(windows)]
    if let Some(dir) = exact_cwd {
        sh.cwd = dir;
        let _ = sh.set_var("PWD", path::to_posix(&sh.cwd));
    }
    sh.rare.get_or_insert_with(Default::default).exec_string = Some(cmd.clone());
    execute(sh, &cmd, &mut io, false);
}
