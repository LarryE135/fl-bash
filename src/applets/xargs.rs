//! Self-written `xargs` subset: -0 -d -n -L -I -P -r -t (commands run through flash-sh,
//! or directly in-process for safe stateless applets).
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

const LONG_OPTIONS: &[&str] = &[
    "--arg-file", "--delimiter", "--eof", "--exit", "--help", "--interactive", "--max-args",
    "--max-chars", "--max-lines", "--max-procs", "--no-run-if-empty", "--null", "--open-tty",
    "--process-slot-var", "--replace", "--show-limits", "--verbose", "--version",
];

fn split_default(s: &str, eof: Option<&str>) -> Result<(Vec<String>, bool), (char, Vec<String>)> {
    let mut out = vec![];
    let mut cur = String::new();
    let mut has = false;
    let mut q: Option<char> = None;
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        match q {
            Some(qc) => {
                if c == qc {
                    q = None;
                } else if c == '\n' {
                    return Err((qc, out));
                } else {
                    cur.push(c);
                }
            }
            None => match c {
                '\'' | '"' => {
                    q = Some(c);
                    has = true;
                }
                '\\' => {
                    if let Some(n) = it.next() {
                        cur.push(n);
                        has = true;
                    }
                }
                ' ' | '\t' | '\n' => {
                    if has || !cur.is_empty() {
                        if eof == Some(cur.as_str()) {
                            return Ok((out, true));
                        }
                        out.push(std::mem::take(&mut cur));
                        has = false;
                    }
                }
                c => cur.push(c),
            },
        }
    }
    if let Some(qc) = q {
        return Err((qc, out));
    }
    if has || !cur.is_empty() {
        if eof == Some(cur.as_str()) {
            return Ok((out, true));
        }
        out.push(cur);
    }
    Ok((out, false))
}

// Keep an escaped newline in the item; the subsequent quote parser removes
// the backslash. A doubled backslash leaves the following newline unescaped.
fn logical_lines(mut input: &str) -> impl Iterator<Item = &str> {
    std::iter::from_fn(move || {
        if input.is_empty() { return None; }
        for (i, _) in input.match_indices('\n') {
            let line = &input[..i];
            if line.bytes().rev().take_while(|&b| b == b'\\').count() % 2 == 0 {
                input = &input[i + 1..];
                return Some(line);
            }
        }
        Some(std::mem::take(&mut input))
    })
}

fn trace_command(argv: &[String]) -> String {
    let mut out = String::new();
    for arg in argv {
        if !out.is_empty() { out.push(' '); }
        if arg.is_empty() {
            out.push_str("''");
        } else if !arg.starts_with(['#', '~']) && !arg.chars().any(|c| {
            c.is_whitespace() || c.is_control() || "!\"$&'()*;<=>?[\\^|`".contains(c)
        }) {
            out.push_str(arg);
        } else if arg.contains('\'') && !arg.contains(['"', '$', '\\', '`']) && !arg.chars().any(char::is_control) {
            out.push('"');
            out.push_str(arg);
            out.push('"');
        } else {
            let mut quoted = false;
            for c in arg.chars() {
                if c.is_control() {
                    if quoted { out.push('\''); quoted = false; }
                    out.push_str("$'");
                    out.extend(c.escape_default());
                    out.push('\'');
                } else {
                    if !quoted { out.push('\''); quoted = true; }
                    if c == '\'' { out.push_str("'\\''"); } else { out.push(c); }
                }
            }
            if quoted { out.push('\''); }
        }
    }
    out
}

fn unescape_replace_line(line: &str) -> Result<String, char> {
    let mut out = String::with_capacity(line.len());
    let mut q: Option<char> = None;
    let mut it = line.chars();
    while let Some(c) = it.next() {
        match q {
            Some(qc) => {
                if c == qc {
                    q = None;
                } else if c == '\n' {
                    return Err(qc);
                } else {
                    out.push(c);
                }
            }
            None => match c {
                '\'' | '"' => q = Some(c),
                '\\' => {
                    if let Some(n) = it.next() {
                        out.push(n);
                    }
                }
                _ => out.push(c),
            },
        }
    }
    if let Some(qc) = q {
        return Err(qc);
    }
    Ok(out)
}

fn parse_delim_val(v: &str) -> Result<u8, ()> {
    if v.is_empty() {
        return Err(());
    }
    if let Some(rest) = v.strip_prefix('\\') {
        let mut chars = rest.chars();
        let ch = match chars.next() {
            Some('a') => '\x07',
            Some('b') => '\x08',
            Some('f') => '\x0c',
            Some('n') => '\n',
            Some('r') => '\r',
            Some('t') => '\t',
            Some('v') => '\x0b',
            Some('\\') => '\\',
            Some('x') if chars.as_str().is_empty() => '\0',
            Some('x') if chars.as_str().bytes().all(|b| b.is_ascii_hexdigit()) =>
                return u8::from_str_radix(chars.as_str(), 16).map_err(|_| ()),
            Some('0'..='7') =>
                return u8::from_str_radix(rest, 8).map_err(|_| ()),
            None => '\\',
            _ => return Err(()),
        };
        if chars.next().is_some() { return Err(()); }
        Ok(ch as u8)
    } else {
        match crate::shell::decode_raw_bytes(v).as_ref() {
            [byte] => Ok(*byte),
            _ => Err(()),
        }
    }
}

// Split before encoding so even a delimiter inside a UTF-8 sequence is a byte.
fn delimited_records(raw: &[u8], delim: u8) -> impl Iterator<Item = String> + '_ {
    raw.split_inclusive(move |&b| b == delim).map(move |record| {
        crate::shell::encode_raw_bytes(record.strip_suffix(&[delim]).unwrap_or(record))
    })
}

/// Conservative UTF-16 code-unit cost of one argument as encoded by Windows `CreateProcessW`
/// (leading space separator + optional quotes + backslash/quote escapes).
fn win_arg_utf16_len(s: &str) -> usize {
    let mut n = 1usize;
    let needs_quote = s.is_empty() || s.bytes().any(|b| matches!(b, b' ' | b'\t' | b'"'));
    if needs_quote {
        n += 2;
    }
    let mut bs = 0usize;
    for ch in s.chars() {
        n += ch.len_utf16();
        if ch == '\\' {
            bs += 1;
        } else {
            if ch == '"' {
                n += bs + 1;
            }
            bs = 0;
        }
    }
    if needs_quote {
        n += bs;
    }
    n
}

/// Platform safe upper bound on command-line length.
/// - Windows: `CreateProcessW` hard limit is 32,767 UTF-16 code units; reserve wrapper + safety margin.
/// - Unix: GNU xargs default cap of 128 KiB minus current environment bytes and headroom.
pub(super) fn os_arg_limits() -> (usize, usize) {
    if crate::path::IS_WIN {
        let exe_u16 = std::env::current_exe()
            .ok()
            .map(|p| win_arg_utf16_len(&p.to_string_lossy()))
            .unwrap_or(260);
        // Reserve exe + `-c "$@" flash-sh` + generous headroom for potential shebang interpreter expansion
        let overhead = exe_u16 + 64 + 1024;
        let win_max = 32_700usize.saturating_sub(overhead).max(4096);
        (win_max, win_max)
    } else {
        let env_bytes: usize = std::env::vars_os()
            .map(|(k, v)| k.len() + v.len() + 2)
            .sum();
        let unix_max = (128 * 1024usize).saturating_sub(env_bytes.min(96 * 1024) + 2048).max(4096);
        (unix_max, usize::MAX)
    }
}

fn cmd_utf16_len(argv: &[String]) -> usize {
    if crate::path::IS_WIN {
        argv.iter().map(|a| win_arg_utf16_len(a)).sum()
    } else {
        0
    }
}

pub(super) fn arg_utf16_cost(s: &str) -> usize {
    if crate::path::IS_WIN { win_arg_utf16_len(s) } else { 0 }
}

/// True when `xargs` can safely run in-process on a shell/pipeline thread (target command is
/// a pure stateless built-in/applet with no path separator and not templated by `-I`).
pub fn is_inproc_eligible(args: &[String]) -> bool {
    inproc_command(args).is_some()
}

// Compute the child's applet context once, in the invoking shell, before
// handing batches to worker threads. Never mutate the process environment.
pub fn context_name(argv: &[String]) -> &str {
    if argv[0] == "xargs" {
        inproc_command(&argv[1..]).unwrap_or("xargs")
    } else {
        &argv[0]
    }
}

pub(crate) fn inproc_command(args: &[String]) -> Option<&str> {
    if std::env::var_os("FLASH_SH_NO_APPLETS").is_some() {
        return None;
    }
    let mut i = 0;
    let mut repl: Option<&str> = None;
    while i < args.len() && args[i].starts_with('-') && args[i].len() > 1 {
        let a = args[i].as_str();
        let long_takes_next = |a: &str, name: &str| a == name;
        if a == "--" {
            i += 1;
            break;
        }
        if a.starts_with("--") {
            let expanded = crate::fast::expand_option(a, LONG_OPTIONS);
            let a = expanded.as_ref();
            if a == "--null" || a == "--no-run-if-empty" || a == "--verbose" || a == "--eof" || a == "--exit" || a == "--show-limits" {
                // no argument
            } else if a == "--max-lines" || a.starts_with("--max-lines=") {
                repl = None;
            } else if a == "--replace" {
                repl = Some("{}");
            } else if let Some(v) = a.strip_prefix("--replace=") {
                // Borrow the inline value from argv, even for an expanded name.
                repl = Some(if v.is_empty() { "{}" } else { args[i].split_once('=')?.1 });
            } else if a == "--arg-file" || a.starts_with("--arg-file=") {
                if long_takes_next(a, "--arg-file") { i += 1; }
            } else if a == "--delimiter" || a.starts_with("--delimiter=") {
                if long_takes_next(a, "--delimiter") { i += 1; }
            } else if a == "--max-args" || a.starts_with("--max-args=") {
                let val_s = if let Some(v) = a.strip_prefix("--max-args=") {
                    Some(v)
                } else {
                    i += 1;
                    args.get(i).map(String::as_str)
                };
                if val_s != Some("1") {
                    repl = None;
                }
            } else if a.starts_with("--eof=") {
                // inline arg
            } else if a == "--max-chars" || a.starts_with("--max-chars=") {
                if long_takes_next(a, "--max-chars") { i += 1; }
            } else if a == "--max-procs" || a.starts_with("--max-procs=") {
                if long_takes_next(a, "--max-procs") { i += 1; }
            } else {
                return None;
            }
            i += 1;
            continue;
        }
        // Clustered short options: e.g. `-0rn1`, `-0r`, `-tr`, `-I{}`
        let mut rest = &a[1..];
        while let Some(c) = rest.chars().next() {
            rest = &rest[c.len_utf8()..];
            match c {
                '0' | 'r' | 't' | 'x' => {}
                'l' => { repl = None; break; }
                'e' => break,
                'i' => {
                    repl = Some(if rest.is_empty() { "{}" } else { rest });
                    break;
                }
                'I' => {
                    if !rest.is_empty() {
                        repl = Some(rest);
                    } else {
                        i += 1;
                        let Some(v) = args.get(i) else { return None };
                        repl = Some(v.as_str());
                    }
                    break;
                }
                'n' => {
                    let val_s = if !rest.is_empty() {
                        Some(rest)
                    } else {
                        i += 1;
                        args.get(i).map(String::as_str)
                    };
                    if val_s != Some("1") {
                        repl = None;
                    }
                    break;
                }
                'L' => {
                    repl = None;
                    if rest.is_empty() {
                        i += 1;
                    }
                    break;
                }
                'a' | 'd' | 's' | 'P' | 'E' => {
                    if rest.is_empty() {
                        i += 1;
                    }
                    break;
                }
                _ => return None,
            }
        }
        i += 1;
    }
    let cmd0 = args.get(i).map_or("echo", String::as_str);
    if cmd0.contains('/') || (crate::path::IS_WIN && cmd0.contains('\\')) {
        return None;
    }
    if repl.is_some_and(|r| !r.is_empty() && cmd0.contains(r)) {
        return None;
    }
    let eligible = match cmd0 {
        ":" | "true" | "false" | "echo" => true,
        "grep" | "egrep" | "fgrep" | "wc" | "sed" | "cat" | "head" | "tail" | "cut" | "tr"
        | "sort" | "uniq" | "tee" | "tac" | "paste" | "comm" | "nl" | "fold" | "join" | "split"
        | "shuf" | "base64" | "od" | "seq" | "expr" | "basename" | "dirname" | "mkdir" | "rm"
        | "rmdir" | "cp" | "mv" | "touch" | "ls" | "ln" | "readlink" | "realpath" | "mktemp" | "du" | "diff"
        | "cygpath" | "md5sum" | "sha256sum" | "cmp" | "expand" => {
            crate::applets::has(cmd0) && !crate::applets::path_first(cmd0)
        }
        _ => false,
    };
    eligible.then_some(cmd0)
}

fn try_run_cmd_inproc(argv: &[String], io: &crate::shell::Io) -> Option<i32> {
    if argv.is_empty() || !crate::fast::enabled() {
        return None;
    }
    let name = argv[0].as_str();
    if name.contains('/') || (crate::path::IS_WIN && name.contains('\\')) {
        return None;
    }
    match name {
        ":" | "true" => return Some(0),
        "false" => return Some(1),
        "echo" => {
            let r = crate::builtins::echo_direct(&argv[1..], io);
            crate::shell::flush_out();
            return Some(r);
        }
        _ => {}
    }
    if std::env::var_os("FLASH_SH_NO_APPLETS").is_some()
        || !crate::applets::has(name)
        || crate::applets::path_first(name)
        || !crate::fast::is_stateless_applet(name, &argv[1..])
    {
        return None;
    }
    if crate::path::IS_WIN
        && argv[1..].iter().any(|a| matches!(a.as_str(), "/dev/zero" | "/dev/urandom" | "/dev/random"))
    {
        return None;
    }
    let cwd = std::env::current_dir().unwrap_or_default();
    let tz = crate::applets::env_applet_ctx(context_name(argv));
    let res = crate::fast::try_run_stateless(argv, &cwd, tz.as_deref(), io);
    if res.is_some() {
        crate::shell::flush_out();
    }
    res
}

// Reserve 126/127 for launch failures. A negative value carries a signal.
fn child_exit(code: i32) -> i32 {
    match code {
        126 | 127 => 123,
        _ => code,
    }
}

/// Launch a real command directly. Only shell builtins and exported
/// functions need a wrapper. This distinguishes failure to start a program
/// from a successful launch followed by exit 126 or 127.
fn run_cmd_xargs(argv: &[String], slot: Option<(&str, usize)>, io: &crate::shell::Io, cwd: Option<&Path>) -> i32 {
    // run_batch_inproc has already tried the stateless path with the shell's
    // streams and directory. Only standalone xargs can use process defaults.
    if cwd.is_none() && slot.is_none() {
        if let Some(code) = try_run_cmd_inproc(argv, io) {
            return child_exit(code);
        }
    }
    let Some(name) = argv.first() else { return 0 };
    let mut sh = crate::shell::Shell::new("xargs", vec![]);
    if let Some(cwd) = cwd { sh.cwd = cwd.to_path_buf(); }
    let cmd = if sh.is_builtin_enabled(name) || sh.funcs.contains_key(name) {
        let mut args = vec!["bash".into(), "-c".into(), "\"$@\"".into(), "flash-sh".into()];
        args.extend_from_slice(argv);
        sh.build_resolved(&args, &[], crate::shell::Resolved::SelfShell)
    } else {
        sh.build_command(argv, &[])
    };
    let mut cmd = match cmd {
        Ok(cmd) => cmd,
        Err((code, msg)) => {
            io.errf(format_args!("xargs: {}\n", msg));
            return code;
        }
    };
    if let Some((name, index)) = slot {
        cmd.env(name, index.to_string());
    }
    match crate::proc::status_with_io(&mut cmd, io) {
        Ok(s) => {
            #[cfg(unix)]
            {
                use std::os::unix::process::ExitStatusExt;
                if let Some(sig) = s.signal() { return -sig; }
            }
            #[cfg(windows)]
            if let Some(code) = s.code() {
                // MSYS reports a signal as signo << 8. The Windows sh wrapper
                // also uses 143 for TERM. Ordinary high exits must keep batching.
                if code & 0xff == 0 && (1..=64).contains(&(code >> 8)) {
                    return -(code >> 8);
                }
                if name == "sh" && code == 143 { return -15; }
                match code as u32 {
                    0xc000_013a => return -2, // CTRL+C
                    0xc000_0005 => return -11, // access violation
                    0xc000_0000.. => return -6,
                    _ => {}
                }
            }
            child_exit(crate::proc::status_code(s))
        }
        Err(e) => {
            io.errf(format_args!("xargs: {}: {}\n", name, crate::shell::io_err_text(&e)));
            if e.kind() == std::io::ErrorKind::NotFound { 127 } else { 126 }
        }
    }
}

fn run_batch_inproc(argv: &[String], cwd: &Path, child_io: &crate::shell::Io, ctx: Option<&str>) -> i32 {
    let Some(name) = argv.first().map(String::as_str) else {
        return 0;
    };
    match name {
        ":" | "true" => return 0,
        "false" => return 1,
        "echo" => {
            let r = crate::builtins::echo_direct(&argv[1..], child_io);
            crate::shell::flush_out();
            return r;
        }
        _ => {}
    }
    let r = crate::fast::try_run_stateless(argv, cwd, ctx, child_io)
        .map(child_exit)
        .unwrap_or_else(|| run_cmd_xargs(argv, None, child_io, Some(cwd)));
    crate::shell::flush_out();
    r
}

pub fn run_inproc(args: Vec<String>, io: &crate::shell::Io, cwd: PathBuf, ctx: Option<&str>) -> i32 {
    run_impl(args, io, Some(&cwd), ctx)
}

pub fn main(args: Vec<String>, io: &crate::shell::Io) -> i32 {
    run_impl(args, io, None, None)
}

fn run_impl(args: Vec<String>, io: &crate::shell::Io, cwd: Option<&Path>, ctx: Option<&str>) -> i32 {
    let inproc = cwd.map(|cwd| (io, cwd));
    let write_err = |msg: &str| {
        if let Some((io, _)) = inproc {
            io.err(msg);
            io.err("\n");
        } else {
            use std::io::Write;
            let mut se = std::io::stderr();
            let _ = se.write_all(&crate::shell::decode_raw_bytes(msg));
            let _ = se.write_all(b"\n");
        }
    };
    let mut i = 0;
    let mut delim: Option<u8> = None;
    // -L and -l/--max-lines have the same effect but distinct GNU diagnostics.
    enum Batch { Args(usize), Lines(usize), OptionalLines(usize), Replace(String) }
    use Batch::*;
    let mut batch = None;
    let mut set_batch = |next: Batch| {
        let old = match (&batch, &next) {
            (Some(Replace(_)), Args(1)) => return, // -I already implies one item.
            (Some(Args(_)), Args(_)) | (Some(Replace(_)), Replace(_))
            | (Some(Lines(_) | OptionalLines(_)), Lines(_) | OptionalLines(_)) | (None, _) => None,
            (Some(Args(_)), _) => Some("--max-args"),
            (Some(Lines(_) | OptionalLines(_)), _) => Some("--max-lines"),
            (Some(Replace(_)), _) => Some("--replace"),
        };
        if let Some(old) = old {
            let new = match next {
                Args(_) => "--max-args/-n",
                Lines(_) => "-L",
                OptionalLines(_) => "--max-lines/-l",
                Replace(_) => "--replace/-I/-i",
            };
            write_err(&format!("xargs: warning: options {old} and {new} are mutually exclusive, ignoring previous {old} value"));
        }
        batch = Some(next);
    };
    let mut maxs: Option<usize> = None;
    let mut maxp: usize = 1;
    let mut slot_var = None;
    let mut eof_str: Option<String> = None;
    let mut arg_file: Option<String> = None;
    let mut noempty = false;
    let mut trace = false;
    let mut exit_on_size = false;
    let mut show_limits = false;
    while i < args.len() && args[i].starts_with('-') && args[i].len() > 1 {
        let a = crate::fast::expand_option(&args[i], LONG_OPTIONS);
        let long_val = |i: &mut usize, name: &str| -> Option<String> {
            if let Some(rest) = a.strip_prefix(name) {
                if let Some(v) = rest.strip_prefix('=') {
                    return Some(v.to_string());
                }
                if rest.is_empty() {
                    *i += 1;
                    return args.get(*i).cloned();
                }
            }
            None
        };
        let req_arg = |c: &str| write_err(&format!("xargs: option requires an argument -- '{}'", c));
        let bad_num = |c: &str, v: &str| write_err(&format!("xargs: invalid number '{}' for {} option", v, c));
        if a == "--" {
            i += 1;
            break;
        }
        if a.starts_with("--") {
            if a == "--exit" {
                exit_on_size = true;
            } else if a == "--show-limits" {
                show_limits = true;
            } else if a == "--null" {
                delim = Some(0);
            } else if a == "--arg-file" || a.starts_with("--arg-file=") {
                let Some(v) = long_val(&mut i, "--arg-file") else { req_arg("--arg-file"); return 1; };
                arg_file = Some(v);
            } else if a == "--delimiter" || a.starts_with("--delimiter=") {
                let Some(v) = long_val(&mut i, "--delimiter") else { req_arg("--delimiter"); return 1; };
                match parse_delim_val(&v) {
                    Ok(c) => delim = Some(c),
                    Err(()) => { write_err(&format!("xargs: invalid argument '{}' to '--delimiter'", v)); return 1; }
                }
            } else if a == "--max-args" || a.starts_with("--max-args=") {
                match long_val(&mut i, "--max-args") {
                    Some(v) => match v.parse::<usize>() {
                        Ok(n) if n > 0 => set_batch(Args(n)),
                        _ => { bad_num("--max-args", &v); return 1; }
                    },
                    None => { req_arg("--max-args"); return 1; }
                }
            } else if a == "--max-lines" || a.starts_with("--max-lines=") {
                if a == "--max-lines" {
                    set_batch(OptionalLines(1));
                } else {
                    let v = a.strip_prefix("--max-lines=").unwrap_or("");
                    match v.parse::<usize>() {
                        Ok(n) if n > 0 => set_batch(OptionalLines(n)),
                        _ => { bad_num("--max-lines", v); return 1; }
                    }
                }
            } else if a == "--replace" {
                set_batch(Replace("{}".into()));
            } else if let Some(v) = a.strip_prefix("--replace=") {
                set_batch(Replace(v.to_string()));
            } else if a == "--no-run-if-empty" {
                noempty = true;
            } else if a == "--verbose" {
                trace = true;
            } else if a == "--max-chars" || a.starts_with("--max-chars=") {
                match long_val(&mut i, "--max-chars") {
                    Some(v) => match v.parse::<usize>() {
                        Ok(n) if n > 0 => maxs = Some(n),
                        _ => { bad_num("--max-chars", &v); return 1; }
                    },
                    None => { req_arg("--max-chars"); return 1; }
                }
            } else if a == "--max-procs" || a.starts_with("--max-procs=") {
                match long_val(&mut i, "--max-procs") {
                    Some(v) => match v.parse::<usize>() {
                        Ok(n) => maxp = n,
                        Err(_) => { bad_num("--max-procs", &v); return 1; }
                    },
                    None => { req_arg("--max-procs"); return 1; }
                }
            } else if a == "--process-slot-var" || a.starts_with("--process-slot-var=") {
                let Some(v) = long_val(&mut i, "--process-slot-var") else { req_arg("--process-slot-var"); return 1; };
                if v.is_empty() || v.contains(['=', '\0']) {
                    write_err("xargs: invalid process slot variable name");
                    return 1;
                }
                slot_var = Some(v);
            } else if let Some(v) = a.strip_prefix("--eof=") {
                eof_str = if v.is_empty() { None } else { Some(v.to_string()) };
            } else if a == "--eof" {
                eof_str = None;
            } else {
                write_err(&format!("xargs: invalid option -- '{}'", a.trim_start_matches('-')));
                return 1;
            }
            i += 1;
            continue;
        }
        // Clustered short options: e.g. `-0rn1`, `-0r`, `-tr`, `-d\072`
        let mut rest = &a[1..];
        while let Some(c) = rest.chars().next() {
            rest = &rest[c.len_utf8()..];
            let take_val = |rest: &str, idx: &mut usize| -> Option<String> {
                if !rest.is_empty() {
                    Some(rest.to_string())
                } else {
                    *idx += 1;
                    args.get(*idx).cloned()
                }
            };
            match c {
                '0' => delim = Some(0),
                'r' => noempty = true,
                't' => trace = true,
                'x' => exit_on_size = true,
                'l' => {
                    let v = if rest.is_empty() { "1" } else { rest };
                    let Ok(n @ 1..) = v.parse::<usize>() else { bad_num("-l", v); return 1 };
                    set_batch(OptionalLines(n));
                    break;
                }
                'i' => {
                    set_batch(Replace(if rest.is_empty() { "{}".into() } else { rest.to_string() }));
                    break;
                }
                'I' => {
                    match take_val(rest, &mut i) {
                        Some(v) => set_batch(Replace(v)),
                        None => { req_arg("I"); return 1; }
                    }
                    break;
                }
                'a' => {
                    let Some(v) = take_val(rest, &mut i) else { req_arg("a"); return 1; };
                    arg_file = Some(v);
                    break;
                }
                'd' => {
                    let Some(v) = take_val(rest, &mut i) else { req_arg("d"); return 1; };
                    match parse_delim_val(&v) {
                        Ok(c) => delim = Some(c),
                        Err(()) => { write_err(&format!("xargs: invalid argument '{}' to '-d'", v)); return 1; }
                    }
                    break;
                }
                'n' => {
                    match take_val(rest, &mut i) {
                        Some(v) => match v.parse::<usize>() {
                            Ok(n) if n > 0 => set_batch(Args(n)),
                            _ => { bad_num("-n", &v); return 1; }
                        },
                        None => { req_arg("n"); return 1; }
                    }
                    break;
                }
                'L' => {
                    match take_val(rest, &mut i) {
                        Some(v) => match v.parse::<usize>() {
                            Ok(n) if n > 0 => set_batch(Lines(n)),
                            _ => { bad_num("-L", &v); return 1; }
                        },
                        None => { req_arg("L"); return 1; }
                    }
                    break;
                }
                's' => {
                    match take_val(rest, &mut i) {
                        Some(v) => match v.parse::<usize>() {
                            Ok(n) if n > 0 => maxs = Some(n),
                            _ => { bad_num("-s", &v); return 1; }
                        },
                        None => { req_arg("s"); return 1; }
                    }
                    break;
                }
                'P' => {
                    match take_val(rest, &mut i) {
                        Some(v) => match v.parse::<usize>() {
                            Ok(n) => maxp = n,
                            Err(_) => { bad_num("-P", &v); return 1; }
                        },
                        None => { req_arg("P"); return 1; }
                    }
                    break;
                }
                'e' => {
                    eof_str = (!rest.is_empty()).then(|| rest.to_string());
                    break;
                }
                'E' => {
                    match take_val(rest, &mut i) {
                        Some(v) => eof_str = if v.is_empty() { None } else { Some(v) },
                        None => { req_arg("E"); return 1; }
                    }
                    break;
                }
                _ => {
                    write_err(&format!("xargs: invalid option -- '{}'", c));
                    return 1;
                }
            }
        }
        i += 1;
    }
    if delim.is_some() && eof_str.is_some() {
        write_err("xargs: warning: the -E option has no effect if -0 or -d is used.\n");
    }
    let (os_byte_max, os_win_max) = os_arg_limits();
    let limit = maxs.map_or(os_byte_max, |m| m.min(os_byte_max));
    if show_limits {
        let env_bytes: usize = std::env::vars_os().map(|(k, v)| k.len() + v.len() + 2).sum();
        write_err(&format!("Your environment variables take up {env_bytes} bytes"));
        write_err(&format!("Maximum length of command we could actually use: {os_byte_max}"));
        write_err(&format!("Size of command buffer we are actually using: {limit}"));
    }
    let mut cmd: Vec<String> = args[i..].to_vec();
    if cmd.is_empty() {
        cmd.push("echo".into());
    }
    // -a - uses the default input stream. An explicit file (even /dev/stdin)
    // leaves the child's standard input connected to the caller.
    let arg_file = arg_file.as_deref().filter(|&name| name != "-");
    let is_arg_stdin = matches!(arg_file, Some("/dev/stdin" | "/dev/fd/0" | "/proc/self/fd/0"));
    let raw = if let Some(path_s) = arg_file.filter(|_| !is_arg_stdin) {
        let p = match inproc {
            Some((_, cwd)) => crate::path::resolve(cwd, path_s),
            None => crate::path::resolve(&std::env::current_dir().unwrap_or_default(), path_s),
        };
        let read = match crate::shell::dev_std_fd(path_s) {
            Some(fd) if cfg!(windows) || fd <= 2 || io.get_fd(fd).is_some() => {
                let mut buf = Vec::new();
                io.get_fd(fd).ok_or(std::io::ErrorKind::NotConnected.into())
                    .and_then(|f| f.as_ref().read_to_end(&mut buf)).map(|_| buf)
            }
            _ => std::fs::read(p),
        };
        match read {
            Ok(b) => b,
            Err(e) => {
                write_err(&format!("xargs: {}: {}", path_s, crate::shell::io_err_text(&e)));
                return 1;
            }
        }
    } else {
        let mut buf = vec![];
        let read = match inproc {
            Some((io, _)) => io.fds[0].as_deref().ok_or(std::io::ErrorKind::NotConnected.into())
                .and_then(|mut f| f.read_to_end(&mut buf)),
            None => std::io::stdin().read_to_end(&mut buf),
        };
        if let Err(e) = read {
            write_err(&format!("xargs: standard input: {}", crate::shell::io_err_text(&e)));
            return 1;
        }
        buf
    };
    let mut child_io = io.clone();
    if arg_file.is_none() {
        let null_path = if cfg!(windows) { "NUL" } else { "/dev/null" };
        child_io.fds[0] = match std::fs::File::open(null_path) {
            Ok(file) => Some(Arc::new(file)),
            Err(e) => {
                write_err(&format!("xargs: {}: {}", null_path, crate::shell::io_err_text(&e)));
                return 1;
            }
        };
    }
    let input = crate::shell::encode_raw_cow(if delim.is_none() { &raw } else { &[] });

    let mut st = 0;
    let mut queued: Vec<Vec<String>> = Vec::new();
    let parallel = maxp != 1;
    let exec_argv = |argv: &[String], index: usize| -> i32 {
        let code = match cwd {
            Some(cwd) => run_batch_inproc(argv, cwd, &child_io, ctx),
            None => run_cmd_xargs(argv, slot_var.as_deref().map(|name| (name, index)), &child_io, None),
        };
        match code {
            0 | 126 | 127 => code,
            255 => {
                write_err(&format!("xargs: {}: exited with status 255; aborting", argv[0]));
                124
            }
            sig if sig < 0 => {
                write_err(&format!("xargs: {}: terminated by signal {}", argv[0], sig.unsigned_abs()));
                125
            }
            _ => 123,
        }
    };
    let run_one = |argv: &[String], st: &mut i32| -> bool {
        if trace { write_err(&trace_command(argv)); }
        let r = exec_argv(argv, 0);
        *st = (*st).max(r);
        r > 123
    };
    let finish = |batches: Vec<Vec<String>>, st: &mut i32| -> i32 {
        if batches.is_empty() {
            return *st;
        }
        if batches.len() == 1 {
            run_one(&batches[0], st);
            return *st;
        }
        const MAX_WORKERS: usize = 256;
        let workers = (if maxp == 0 { MAX_WORKERS } else { maxp })
            .min(batches.len())
            .min(MAX_WORKERS)
            .max(1);
        let next = AtomicUsize::new(0);
        let abort = AtomicBool::new(false);
        let status = Mutex::new(*st);
        let trace_lock = Mutex::new(());
        let exec_argv = &exec_argv;
        let write_err_ref = &write_err;
        std::thread::scope(|s| {
            for slot in 0..workers {
                let batches = &batches;
                let next = &next;
                let abort = &abort;
                let status = &status;
                let trace_lock = &trace_lock;
                s.spawn(move || loop {
                    if abort.load(Ordering::Acquire) {
                        break;
                    }
                    let idx = next.fetch_add(1, Ordering::Relaxed);
                    if idx >= batches.len() {
                        break;
                    }
                    let argv = &batches[idx];
                    if trace {
                        let _g = trace_lock.lock().unwrap();
                        write_err_ref(&trace_command(argv));
                    }
                    let r = exec_argv(argv, slot);
                    if r > 123 {
                        let mut g = status.lock().unwrap();
                        if !abort.swap(true, Ordering::AcqRel) { *g = r; }
                        break;
                    } else if r != 0 {
                        let mut g = status.lock().unwrap();
                        if *g == 0 {
                            *g = 123;
                        }
                    }
                });
            }
        });
        *st = *status.lock().unwrap();
        *st
    };
    let dispatch = |queued: &mut Vec<Vec<String>>, argv: Vec<String>, st: &mut i32| -> bool {
        if parallel {
            queued.push(argv);
            false
        } else {
            run_one(&argv, st)
        }
    };
    let quote_err = |qc: char| {
        let kind = if qc == '\'' { "single" } else { "double" };
        write_err(&format!("xargs: unmatched {} quote; by default quotes are special to xargs unless you use the -0 option", kind));
        1
    };
    if delim.is_none() && input.as_bytes().contains(&0) {
        write_err("xargs: WARNING: a NUL character occurred in the input; use -0");
    }
    let truncate_nul = |s: &mut String| {
        if let Some(n) = s.find('\0') { s.truncate(n); }
    };
    if let Some(Replace(r)) = batch {
        if r.is_empty() {
            if raw.is_empty() || (delim.is_none() && input.trim_matches([' ', '\t', '\n']).is_empty()) {
                return 0;
            }
            write_err("xargs: command too long");
            return 1;
        }
        let substitute = |line: &str| -> Result<Vec<String>, &'static str> {
            const LINE: &str = "xargs: argument line too long";
            // The input record needs its own terminating NUL, even if the
            // template never uses it. Check before allocating replacements.
            if crate::shell::decode_raw_bytes(line).len() >= limit { return Err(LINE); }
            let argv: Vec<_> = std::iter::once(cmd[0].clone())
                .chain(cmd[1..].iter().map(|arg| arg.replace(&r, line))).collect();
            let bytes: usize = argv.iter().map(|a| crate::shell::decode_raw_bytes(a).len() + 1).sum();
            if bytes > limit || cmd_utf16_len(&argv) > os_win_max {
                // An unadorned replacement is a single input item. Extra
                // literal text or arguments can exhaust the list budget.
                return Err(if cmd.len() == 2 && cmd[1] == r { LINE } else { "xargs: argument list too long" });
            }
            Ok(argv)
        };
        if let Some(d) = delim {
            for line in delimited_records(&raw, d) {
                let line = line.split('\0').next().unwrap();
                let argv = match substitute(line) {
                    Ok(args) => args,
                    Err(msg) => { finish(queued, &mut st); write_err(msg); return 1; }
                };
                if dispatch(&mut queued, argv, &mut st) {
                    break;
                }
            }
            return finish(queued, &mut st);
        }
        for raw_line in logical_lines(&input) {
            let trimmed = raw_line.trim_start_matches([' ', '\t', '\r', '\x0b', '\x0c']);
            if trimmed.is_empty() {
                continue;
            }
            let mut unescaped = match unescape_replace_line(trimmed) {
                Ok(v) => v,
                Err(qc) => {
                    finish(std::mem::take(&mut queued), &mut st);
                    return quote_err(qc);
                }
            };
            truncate_nul(&mut unescaped);
            if eof_str.as_deref() == Some(&unescaped) { break; }
            let argv = match substitute(&unescaped) {
                Ok(args) => args,
                Err(msg) => { finish(queued, &mut st); write_err(msg); return 1; }
            };
            if dispatch(&mut queued, argv, &mut st) {
                break;
            }
        }
        return finish(queued, &mut st);
    }
    let mut maxn = if let Some(Args(n)) = batch { Some(n) } else { None };
    let maxl = if let Some(Lines(n) | OptionalLines(n)) = batch { Some(n) } else { None };
    let base: usize = cmd.iter().map(|c| c.len() + 1).sum();
    let base_u16: usize = cmd_utf16_len(&cmd);
    if base > limit || base_u16 > os_win_max {
        write_err("xargs: argument line too long");
        return 1;
    }
    let mut bad_quote = None;
    let mut items: Vec<String> = match delim {
        Some(d) => {
            // A delimited record is one logical line, including empty records.
            maxn = maxn.or(maxl);
            delimited_records(&raw, d).collect()
        }
        None => {
            if let Some(l) = maxl {
                // Group by logical lines: a physical line ending with a blank (' ' or '\t')
                // logically continues onto the next physical line per POSIX/GNU xargs -L.
                let mut lines: Vec<String> = Vec::new();
                let mut cur_ln = String::new();
                let mut continuing = false;
                for ln in logical_lines(&input) {
                    if ln.trim_matches([' ', '\t']).is_empty() { continue; }
                    if continuing {
                        cur_ln.push(' ');
                        cur_ln.push_str(ln);
                    } else {
                        cur_ln.clear();
                        cur_ln.push_str(ln);
                    }
                    if ln.ends_with([' ', '\t']) && unescape_replace_line(ln).is_ok() {
                        continuing = true;
                        continue;
                    }
                    continuing = false;
                    if !cur_ln.trim_matches([' ', '\t']).is_empty() {
                        lines.push(std::mem::take(&mut cur_ln));
                    }
                }
                if continuing && !cur_ln.trim_matches([' ', '\t']).is_empty() {
                    lines.push(cur_ln);
                }
                if lines.is_empty() {
                    if !noempty {
                        dispatch(&mut queued, cmd.clone(), &mut st);
                    }
                    return finish(queued, &mut st);
                }
                let l = l.max(1);
                let mut li = 0;
                let mut eof_hit = false;
                while li < lines.len() && !eof_hit {
                    let mut argv = cmd.clone();
                    let mut size = base;
                    let mut u16_size = base_u16;
                    let mut line_cnt = 0;
                    while li < lines.len() && line_cnt < l {
                        let (mut parsed, hit_eof) = match split_default(&lines[li], eof_str.as_deref()) {
                            Ok(v) => v,
                            Err((qc, _)) => {
                                // Only earlier complete -L batches may run.
                                finish(queued, &mut st);
                                return quote_err(qc);
                            }
                        };
                        parsed.iter_mut().for_each(truncate_nul);
                        if hit_eof {
                            eof_hit = true;
                            if parsed.is_empty() {
                                if li == 0 && !noempty {
                                    dispatch(&mut queued, cmd.clone(), &mut st);
                                }
                                break;
                            }
                        }
                        let add_b: usize = parsed.iter().map(|s| s.len() + 1).sum();
                        let add_u: usize = parsed.iter().map(|s| arg_utf16_cost(s)).sum();
                        // -L implies -x. Never dispatch a partial logical line or batch.
                        if size + add_b > limit || u16_size + add_u > os_win_max {
                            finish(queued, &mut st);
                            write_err("xargs: argument list too long");
                            return 1;
                        }
                        size += add_b;
                        u16_size += add_u;
                        argv.extend(parsed);
                        li += 1;
                        line_cnt += 1;
                        if eof_hit {
                            break;
                        }
                    }
                    if line_cnt > 0 && dispatch(&mut queued, argv, &mut st) {
                        return finish(queued, &mut st);
                    }
                }
                return finish(queued, &mut st);
            }
            match split_default(&input, eof_str.as_deref()) {
                Ok((v, _)) => v,
                Err((qc, v)) => {
                    bad_quote = Some(qc);
                    v
                }
            }
        }
    };
    items.iter_mut().for_each(truncate_nul);
    if items.is_empty() {
        if let Some(qc) = bad_quote { return quote_err(qc); }
        if !noempty {
            dispatch(&mut queued, cmd.clone(), &mut st);
        }
        return finish(queued, &mut st);
    }
    let n = maxn.unwrap_or(usize::MAX).max(1);
    // -s: GNU counts every argument (command included) plus its terminating NUL;
    // on Windows also enforce CreateProcessW's 32,767 UTF-16 code-unit limit.
    let mut k = 0;
    while k < items.len() {
        let mut argv = cmd.clone();
        let mut size = base;
        let mut u16_size = base_u16;
        let mut taken = 0;
        while k < items.len() && taken < n {
            let ib = items[k].len() + 1;
            let iu = arg_utf16_cost(&items[k]);
            if size + ib > limit || u16_size + iu > os_win_max {
                // With -x, reject a single impossible item before running
                // pending arguments. Otherwise -s alone may split the batch.
                let oversized = base + ib > limit || base_u16 + iu > os_win_max;
                if taken == 0 || (exit_on_size && (oversized || maxn.is_some())) || maxl.is_some() {
                    finish(queued, &mut st);
                    write_err(if oversized { "xargs: argument line too long" } else { "xargs: argument list too long" });
                    return 1;
                }
                break;
            }
            size += ib;
            u16_size += iu;
            argv.push(items[k].clone());
            k += 1;
            taken += 1;
        }
        if dispatch(&mut queued, argv, &mut st) {
            break;
        }
    }
    let code = finish(queued, &mut st);
    if let Some(qc) = bad_quote { return quote_err(qc); }
    code
}
