//! flash-sh: a small Bash-compatible shell for non-interactive use (AI tool calls), Windows first.
mod applets;
mod arith;
mod ast;
mod builtins;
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

const HELP: &str = "flash-sh - Bash-compatible shell (non-interactive)

usage:
  flash-sh [options] -c 'script' [name [args...]]
  flash-sh [options] script.sh [args...]
  flash-sh [options] < script.sh        (script read from stdin)

options:
  -c SCRIPT          run SCRIPT
  -s                 read the script from stdin
  -e -u -x           set -e / set -u / set -x
  -o OPTION          set -o OPTION (e.g. pipefail)
  --timeout SECS     kill the whole process tree after SECS seconds, exit 124
  --applets          list built-in commands (coreutils/grep/sed/find/xargs)
  --version          print version
";

fn main() {
    // applet (multi-call) mode
    if std::env::var_os("FLASH_SH_APPLET").is_some() {
        std::env::remove_var("FLASH_SH_APPLET");
        proc::applet_init();
        let args: Vec<String> = std::env::args().skip(1).collect();
        if args.is_empty() {
            eprintln!("flash-sh: applet name missing");
            std::process::exit(2);
        }
        let code = applets::run(args);
        shell::flush_out();
        std::process::exit(code);
    }
    // invoked as e.g. ls.exe (copied/linked) -> applet
    let argv0 = std::env::args().next().unwrap_or_default();
    let base = argv0.rsplit(['/', '\\']).next().unwrap_or("").trim_end_matches(".exe").to_string();
    if base != "flash-sh" && applets::has(&base) {
        proc::applet_init();
        let mut args: Vec<String> = std::env::args().skip(1).collect();
        args.insert(0, base);
        let code = applets::run(args);
        shell::flush_out();
        std::process::exit(code);
    }

    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.len() == 1 && args[0] == "--standby" {
        run_standby();
    }
    let mut i = 0;
    let mut script: Option<String> = None;
    let mut file: Option<String> = None;
    let mut timeout: Option<f64> = None;
    let mut set_opts: Vec<(String, bool)> = vec![];
    let mut from_stdin = false;
    while i < args.len() {
        let a = &args[i];
        match a.as_str() {
            "-c" => {
                i += 1;
                match args.get(i) {
                    Some(s) => script = Some(s.clone()),
                    None => {
                        eprintln!("flash-sh: -c: option requires an argument");
                        std::process::exit(2);
                    }
                }
                i += 1;
                break;
            }
            "-s" => {
                from_stdin = true;
                i += 1;
                break;
            }
            "--timeout" => {
                i += 1;
                timeout = args
                    .get(i)
                    .and_then(|s| s.trim_end_matches('s').parse::<f64>().ok())
                    .filter(|&v| v.is_finite() && v >= 0.0);
                if timeout.is_none() {
                    eprintln!("flash-sh: --timeout needs a non-negative finite number of seconds");
                    std::process::exit(2);
                }
            }
            "--version" => {
                println!("flash-sh {} (bash-compatible subset)", env!("CARGO_PKG_VERSION"));
                return;
            }
            "--help" | "-h" => {
                print!("{}", HELP);
                return;
            }
            "--applets" => {
                println!("{}", applets::names().join(" "));
                return;
            }
            "-o" | "+o" => {
                i += 1;
                if let Some(n) = args.get(i) {
                    set_opts.push((n.clone(), a == "-o"));
                }
            }
            "--" => {
                i += 1;
                break;
            }
            "--norc" | "--noprofile" | "-l" | "--login" | "-i" => {}
            s if (s.starts_with('-') || s.starts_with('+')) && s.len() > 1 && !s.starts_with("--") => {
                let on = s.starts_with('-');
                for c in s[1..].chars() {
                    match c {
                        'c' => {
                            i += 1;
                            script = args.get(i).cloned();
                        }
                        's' => from_stdin = true,
                        _ => set_opts.push((c.to_string(), on)),
                    }
                }
                if script.is_some() {
                    i += 1;
                    break;
                }
            }
            _ => {
                file = Some(a.clone());
                i += 1;
                break;
            }
        }
        i += 1;
    }
    let rest: Vec<String> = args[i.min(args.len())..].to_vec();
    proc::init();
    if let Some(t) = timeout {
        proc::start_timeout(t);
    }
    let io = Io::from_std();
    let (src, arg0, pos) = if let Some(s) = script {
        let arg0 = rest.first().cloned().unwrap_or_else(|| "flash-sh".into());
        let pos = if rest.len() > 1 { rest[1..].to_vec() } else { vec![] };
        (s, arg0, pos)
    } else if let Some(f) = file {
        shell::SCRIPT_FILE.store(true, std::sync::atomic::Ordering::Relaxed);
        let p = path::resolve(&std::env::current_dir().unwrap_or_default(), &f);
        match std::fs::read(&p) {
            Ok(b) => (String::from_utf8_lossy(&b).into_owned(), f, rest),
            Err(e) => {
                eprintln!("flash-sh: {}: {}", f, shell::io_err_text(&e));
                std::process::exit(127);
            }
        }
    } else {
        let _ = from_stdin;
        use std::io::Read;
        let mut s = String::new();
        let mut b = vec![];
        let _ = std::io::stdin().read_to_end(&mut b);
        s.push_str(&String::from_utf8_lossy(&b));
        (s, "flash-sh".to_string(), rest)
    };
    let src = src.strip_prefix('\u{feff}').unwrap_or(&src).to_string();
    let mut sh = Shell::new(&arg0, pos);
    if shell::SCRIPT_FILE.load(std::sync::atomic::Ordering::Relaxed) {
        sh.source_stack.push(arg0.clone());
    }
    for (o, on) in set_opts {
        let flag = if on { "-o" } else { "+o" };
        let long = match o.as_str() {
            "e" => "errexit",
            "E" => "errtrace",
            "u" => "nounset",
            "x" => "xtrace",
            "f" => "noglob",
            "C" => "noclobber",
            "a" => "allexport",
            other => other,
        }
        .to_string();
        let _ = builtins::run(&mut sh, &["set".into(), flag.into(), long], &io);
    }
    let code = match sh.run_source(&src, &io) {
        Ok(s) => s,
        Err(Flow::Exit(s)) => s,
        Err(Flow::Return(s)) => s,
        Err(_) => sh.status,
    };
    sh.status = code;
    let code = sh.run_exit_trap(&io).unwrap_or(code);
    shell::flush_out();
    shell::flush_procsubs();
    use std::io::Write;
    let _ = std::io::stdout().flush();
    std::process::exit(code);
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
///   2) Parent writes one frame on stdin, then closes stdin (EOF):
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
    if got < 4 || &magic != b"FSH1" {
        std::process::exit(2);
    }

    const MAX_FRAME_BYTES: usize = 64 * 1024 * 1024;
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
    let read_str = |r: &mut std::io::StdinLock, max_len: usize, budget: &mut usize, extra_budget: Option<&mut usize>| -> Option<String> {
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
        Some(String::from_utf8_lossy(&buf).into_owned())
    };

    let Some(timeout_ms) = read_u64(&mut stdin) else { std::process::exit(2); };
    let Some(cwd) = read_str(&mut stdin, 64 * 1024, &mut frame_rem, None) else { std::process::exit(2); };
    let Some(cmd) = read_str(&mut stdin, 64 * 1024 * 1024, &mut frame_rem, None) else { std::process::exit(2); };
    let Some(env_count) = read_u32(&mut stdin) else { std::process::exit(2); };
    if env_count > 65536 {
        std::process::exit(2);
    }
    let mut env_pairs: Vec<(String, String)> = Vec::with_capacity((env_count as usize).min(256));
    for _ in 0..env_count {
        let Some(k) = read_str(&mut stdin, 64 * 1024, &mut frame_rem, Some(&mut env_rem)) else { std::process::exit(2); };
        let Some(v) = read_str(&mut stdin, 1024 * 1024, &mut frame_rem, Some(&mut env_rem)) else { std::process::exit(2); };
        let is_applet_var = if path::IS_WIN {
            k.eq_ignore_ascii_case("FLASH_SH_APPLET")
        } else {
            k == "FLASH_SH_APPLET"
        };
        if !is_applet_var {
            env_pairs.push((k, v));
        }
    }
    drop(stdin);

    // Reconcile OS process env with parent's sanitized env (diff-only to avoid redundant syscalls).
    let cur: Vec<(String, String)> = std::env::vars().collect();
    for (ck, _) in &cur {
        if ck.is_empty() || ck.contains('=') || ck.contains('\0') {
            continue;
        }
        let keep = env_pairs.iter().any(|(nk, _)| {
            if path::IS_WIN { nk.eq_ignore_ascii_case(ck) } else { nk == ck }
        });
        if !keep {
            std::env::remove_var(ck);
        }
    }
    for (nk, nv) in &env_pairs {
        if nk.is_empty() || nk.contains('=') || nk.contains('\0') || nv.contains('\0') {
            continue;
        }
        let same = cur.iter().any(|(ck, cv)| {
            (if path::IS_WIN { ck.eq_ignore_ascii_case(nk) } else { ck == nk }) && cv == nv
        });
        if !same {
            std::env::set_var(nk, nv);
        }
    }
    std::env::remove_var("FLASH_SH_APPLET");

    if !cwd.is_empty() {
        let native_cwd = path::to_native(&cwd);
        if let Err(e) = std::env::set_current_dir(&native_cwd) {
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

    let src = cmd.strip_prefix('\u{feff}').unwrap_or(&cmd).to_string();
    let mut sh = Shell::new("flash-sh", vec![]);
    let code = match sh.run_source(&src, &io) {
        Ok(s) => s,
        Err(Flow::Exit(s)) => s,
        Err(Flow::Return(s)) => s,
        Err(_) => sh.status,
    };
    sh.status = code;
    let code = sh.run_exit_trap(&io).unwrap_or(code);
    shell::flush_out();
    shell::flush_procsubs();
    let _ = std::io::stdout().flush();
    std::process::exit(code);
}
