//! `timeout [-s SIG] [-k DUR] [--preserve-status] DURATION COMMAND [ARG]...` (GNU compatible subset).
//!
//! The command runs as a child process. When the time is up its whole process tree is stopped:
//! on Windows the child is put into its own Job Object and the job is terminated; on Unix the
//! child leads its own process group and the group gets the signal. Exit status 124 = timed out.
use crate::shell::{Io, Shell};
use std::time::{Duration, Instant};

fn parse_duration(s: &str) -> Option<f64> {
    let total = crate::applets::sys_ops::parse_sleep_arg(s)?;
    Some(if total.is_infinite() { 0.0 } else { total })
}

fn signal_name(sig: i32) -> String {
    crate::jobs::sig_name(sig).map(str::to_string).unwrap_or_else(|| sig.to_string())
}

fn quote(sh: &Shell, temps: &[(String, String)], s: &str) -> String {
    let locale = crate::applets::locale_cat_from("LC_CTYPE", |k| sh.get_exported(k, temps));
    let (open, close) = if locale.is_some() && !crate::applets::text::is_c_locale_val(locale.as_deref()) {
        ('‘', '’')
    } else {
        ('\'', '\'')
    };
    let mut out = String::from(open);
    for c in s.chars() {
        match c {
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            _ => {
                if c == close || c == '\\' { out.push('\\'); }
                out.push(c);
            }
        }
    }
    out.push(close);
    out
}

pub fn run(sh: &mut Shell, argv: &[String], temps: &[(String, String)], io: &Io) -> i32 {
    let err = |m: &str| io.err(&format!("timeout: {}\n", m));
    let bad_signal = |value: Option<&str>, long: bool| {
        match value {
            Some(s) => err(&format!("{}: invalid signal", quote(sh, temps, s))),
            None if long => err("option '--signal' requires an argument"),
            None => err("option requires an argument -- 's'"),
        }
        io.err("Try 'timeout --help' for more information.\n");
        125
    };
    let mut sig = 15;
    let mut kill_after: Option<f64> = None;
    let mut preserve = false;
    let mut foreground = false;
    let mut verbose = false;
    let mut i = 1;
    while i < argv.len() {
        let a = argv[i].as_str();
        if a == "--" {
            i += 1;
            break;
        }
        if !a.starts_with('-') || a == "-" {
            break;
        }
        if a.starts_with("--") {
            if a == "--preserve-status" {
                preserve = true;
            } else if a == "--verbose" {
                verbose = true;
            } else if a == "--foreground" {
                foreground = true;
            } else if a == "--signal" || a.starts_with("--signal=") {
                let value = if a == "--signal" {
                    i += 1;
                    argv.get(i).map(String::as_str)
                } else {
                    a.strip_prefix("--signal=")
                };
                let Some(s) = value.and_then(crate::jobs::sig_num) else { return bad_signal(value, true); };
                sig = s;
            } else if a == "--kill-after" {
                i += 1;
                match argv.get(i).and_then(|v| parse_duration(v)) {
                    Some(d) => kill_after = Some(d),
                    None => {
                        err("invalid time interval");
                        return 125;
                    }
                }
            } else if let Some(v) = a.strip_prefix("--kill-after=") {
                match parse_duration(v) {
                    Some(d) => kill_after = Some(d),
                    None => {
                        err("invalid time interval");
                        return 125;
                    }
                }
            } else {
                err(&format!("unrecognized option '{}'", a));
                return 125;
            }
        } else {
            let mut chars = a[1..].chars();
            while let Some(c) = chars.next() {
                match c {
                    'v' => verbose = true,
                    's' => {
                        let rest = chars.as_str();
                        let val = if !rest.is_empty() {
                            Some(rest)
                        } else {
                            i += 1;
                            argv.get(i).map(String::as_str)
                        };
                        let Some(s) = val.and_then(crate::jobs::sig_num) else { return bad_signal(val, false); };
                        sig = s;
                        break;
                    }
                    'k' => {
                        let rest = chars.as_str();
                        let val = if !rest.is_empty() {
                            Some(rest)
                        } else {
                            i += 1;
                            argv.get(i).map(String::as_str)
                        };
                        match val.and_then(parse_duration) {
                            Some(d) => kill_after = Some(d),
                            None => {
                                err("invalid time interval");
                                return 125;
                            }
                        }
                        break;
                    }
                    _ => {
                        err(&format!("invalid option -- '{}'", c));
                        return 125;
                    }
                }
            }
        }
        i += 1;
    }
    let Some(dur) = argv.get(i).and_then(|d| parse_duration(d)) else {
        err(&match argv.get(i) {
            Some(d) => format!("invalid time interval '{}'", d),
            None => "missing operand".to_string(),
        });
        return 125;
    };
    let cmd_argv = &argv[i + 1..];
    if cmd_argv.is_empty() {
        err("missing operand");
        return 125;
    }
    let cmd_name = cmd_argv[0].clone();
    // GNU timeout runs programs only; `timeout 5 echo ok` works there because echo is also
    // /usr/bin/echo. Windows has no such files: a builtin (echo, printf, test, read ...) that is
    // not on PATH runs in a fresh flash-sh instead (functions are not visible, as in bash)
    let built;
    let cmd_argv: &[String] = if crate::builtins::is_builtin(&cmd_argv[0]) && matches!(sh.resolve_command(&cmd_argv[0]), crate::shell::Resolved::NotFound) {
        let mut v = vec!["bash".to_string(), "-c".to_string(), "\"$@\"".to_string(), "flash-sh".to_string()];
        v.extend(cmd_argv.iter().cloned());
        built = v;
        &built
    } else {
        cmd_argv
    };
    let mut cmd = match sh.build_self_or_command(cmd_argv, temps) {
        Ok(c) => c,
        Err((code, _)) => {
            err(&format!("failed to run command '{}': No such file or directory", cmd_argv[0]));
            return if code == 127 { 127 } else { 126 };
        }
    };
    let mut child = match crate::proc::spawn_timeout(&mut cmd, io, foreground, sig) {
        Ok(c) => c,
        Err(e) => {
            err(&format!("failed to run command '{}': {}", cmd_argv[0], crate::shell::io_err_text(&e)));
            return if e.kind() == std::io::ErrorKind::NotFound { 127 } else { 126 };
        }
    };
    drop(cmd);
    let start = Instant::now();
    let deadline = crate::proc::safe_duration(dur).and_then(|d| start.checked_add(d));
    let mut timed_out = false;
    let mut killed_with_sig9 = false;
    let mut kill_deadline: Option<Instant> = None;
    let mut nap = Duration::from_millis(1);
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break crate::proc::status_code(st),
            Ok(None) => {}
            Err(_) => break 1,
        }
        let now = Instant::now();
        if dur > 0.0 && !timed_out && deadline.map_or(false, |dl| now >= dl) {
            timed_out = true;
            if verbose {
                io.errf(format_args!("timeout: sending signal {} to command {}\n", signal_name(sig), quote(sh, temps, &cmd_name)));
            }
            if sig == 9 {
                killed_with_sig9 = true;
            }
            crate::proc::signal(&child, sig);
            kill_deadline = kill_after.filter(|&k| k > 0.0).and_then(|k| crate::proc::safe_duration(k).and_then(|d| now.checked_add(d)));
        }
        if let Some(kd) = kill_deadline {
            if now >= kd {
                if verbose {
                    io.errf(format_args!("timeout: sending signal KILL to command {}\n", quote(sh, temps, &cmd_name)));
                }
                killed_with_sig9 = true;
                crate::proc::signal(&child, 9);
                kill_deadline = None;
            }
        }
        std::thread::sleep(nap);
        nap = (nap * 2).min(Duration::from_millis(20));
    };
    crate::proc::unregister(child.id());
    if timed_out && !preserve {
        if killed_with_sig9 { 137 } else { 124 }
    } else {
        status
    }
}
