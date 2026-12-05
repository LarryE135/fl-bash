//! `timeout [-s SIG] [-k DUR] [--preserve-status] DURATION COMMAND [ARG]...` (GNU compatible subset).
//!
//! The command runs as a child process. When the time is up its whole process tree is stopped:
//! on Windows the child is put into its own Job Object and the job is terminated; on Unix the
//! child leads its own process group and the group gets the signal. Exit status 124 = timed out.
use crate::shell::{Io, Shell};
use std::time::{Duration, Instant};

fn parse_duration(s: &str) -> Option<f64> {
    let (num, mul) = match s.chars().last()? {
        's' => (&s[..s.len() - 1], 1.0),
        'm' => (&s[..s.len() - 1], 60.0),
        'h' => (&s[..s.len() - 1], 3600.0),
        'd' => (&s[..s.len() - 1], 86400.0),
        _ => (s, 1.0),
    };
    let v: f64 = num.parse().ok()?;
    let total = v * mul;
    if v < 0.0 || !v.is_finite() || !total.is_finite() {
        return None;
    }
    Some(total)
}

fn parse_signal(s: &str) -> Option<i32> {
    let u = s.trim_start_matches("SIG").to_ascii_uppercase();
    Some(match u.as_str() {
        "HUP" => 1,
        "INT" => 2,
        "QUIT" => 3,
        "KILL" => 9,
        "USR1" => 10,
        "USR2" => 12,
        "TERM" => 15,
        _ => {
            let n: i32 = u.parse().ok()?;
            if (0..=64).contains(&n) { n } else { return None }
        }
    })
}

fn signal_name(sig: i32) -> String {
    match sig {
        1 => "HUP".into(),
        2 => "INT".into(),
        3 => "QUIT".into(),
        9 => "KILL".into(),
        10 => "USR1".into(),
        12 => "USR2".into(),
        15 => "TERM".into(),
        n => n.to_string(),
    }
}

pub fn run(sh: &mut Shell, argv: &[String], temps: &[(String, String)], io: &Io) -> i32 {
    let err = |m: &str| io.err(&format!("timeout: {}\n", m));
    let mut sig = 15;
    let mut kill_after: Option<f64> = None;
    let mut preserve = false;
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
        let (k, inline) = match a.split_once('=') {
            Some((k, v)) if a.starts_with("--") => (k, Some(v.to_string())),
            _ => (a, None),
        };
        let value = |i: &mut usize, short_rest: &str| -> Option<String> {
            if let Some(v) = &inline {
                return Some(v.clone());
            }
            if !short_rest.is_empty() {
                return Some(short_rest.to_string());
            }
            *i += 1;
            argv.get(*i).cloned()
        };
        match k {
            "--preserve-status" => preserve = true,
            "-v" | "--verbose" => verbose = true,
            "--foreground" => {}
            "-s" | "--signal" => match value(&mut i, "").as_deref().and_then(parse_signal) {
                Some(s) => sig = s,
                None => {
                    err("invalid signal");
                    return 125;
                }
            },
            "-k" | "--kill-after" => match value(&mut i, "").as_deref().and_then(parse_duration) {
                Some(d) => kill_after = Some(d),
                None => {
                    err("invalid time interval");
                    return 125;
                }
            },
            _ if k.starts_with("-s") && k.len() > 2 => match parse_signal(&k[2..]) {
                Some(s) => sig = s,
                None => {
                    err("invalid signal");
                    return 125;
                }
            },
            _ if k.starts_with("-k") && k.len() > 2 => match parse_duration(&k[2..]) {
                Some(d) => kill_after = Some(d),
                None => {
                    err("invalid time interval");
                    return 125;
                }
            },
            _ => {
                err(&format!("unrecognized option '{}'", a));
                return 125;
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
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    let mut child = match crate::shell::spawn_with_io(&mut cmd, io) {
        Ok(c) => c,
        Err(e) => {
            err(&format!("failed to run command '{}': {}", cmd_argv[0], crate::shell::io_err_text(&e)));
            return if e.kind() == std::io::ErrorKind::NotFound { 127 } else { 126 };
        }
    };
    drop(cmd);
    let tree = Tree::attach(&child);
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
                io.err(&format!("timeout: sending signal {} to command '{}'\n", signal_name(sig), cmd_name));
            }
            if sig == 9 {
                killed_with_sig9 = true;
            }
            tree.signal(sig, child.id());
            kill_deadline = kill_after.and_then(|k| crate::proc::safe_duration(k).and_then(|d| now.checked_add(d)));
        }
        if let Some(kd) = kill_deadline {
            if now >= kd {
                if verbose {
                    io.err(&format!("timeout: sending signal KILL to command '{}'\n", cmd_name));
                }
                killed_with_sig9 = true;
                tree.signal(9, child.id());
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

/// The child's process tree.
struct Tree {
    #[cfg(windows)]
    job: isize,
}

impl Tree {
    #[cfg(windows)]
    fn attach(child: &std::process::Child) -> Tree {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::JobObjects::{AssignProcessToJobObject, CreateJobObjectW};
        unsafe {
            let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if !job.is_null() {
                if AssignProcessToJobObject(job, child.as_raw_handle() as _) != 0 {
                    return Tree { job: job as isize };
                }
                CloseHandle(job);
            }
            Tree { job: 0 }
        }
    }
    #[cfg(not(windows))]
    fn attach(_child: &std::process::Child) -> Tree {
        Tree {}
    }

    fn signal(&self, sig: i32, pid: u32) {
        if sig == 0 || !(1..=64).contains(&sig) {
            return;
        }
        #[cfg(windows)]
        unsafe {
            use windows_sys::Win32::Foundation::CloseHandle;
            use windows_sys::Win32::System::JobObjects::TerminateJobObject;
            use windows_sys::Win32::System::Threading::{OpenProcess, TerminateProcess, PROCESS_TERMINATE};
            if self.job != 0 {
                TerminateJobObject(self.job as _, 128 + sig as u32);
            } else if pid != 0 {
                let h = OpenProcess(PROCESS_TERMINATE, 0, pid);
                if !h.is_null() {
                    TerminateProcess(h, 128 + sig as u32);
                    CloseHandle(h);
                }
            }
        }
        #[cfg(unix)]
        unsafe {
            if pid > 1 && pid <= i32::MAX as u32 {
                libc::kill(-(pid as i32), sig);
            }
            if pid > 0 && pid <= i32::MAX as u32 {
                libc::kill(pid as i32, sig);
            }
        }
    }
}

impl Drop for Tree {
    fn drop(&mut self) {
        #[cfg(windows)]
        unsafe {
            if self.job != 0 {
                windows_sys::Win32::Foundation::CloseHandle(self.job as _);
            }
        }
    }
}
