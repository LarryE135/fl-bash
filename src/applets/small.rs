//! Small applets (`nproc`, `cmp`), runnable both in-process via `&Io` and as standalone applets.
use crate::applets::{err_extra, err_io, err_msg, err_unrec_opt, err_val};
use crate::shell::Io;
use std::io::Read;
use std::path::Path;

/// Small applets with one completed output buffer must see the actual write
/// result, including errors that would otherwise surface after applet exit.
pub(super) fn write_stdout(io: &Io, cmd: &str, data: &[u8], status: i32, failure: i32) -> i32 {
    use std::io::Write;
    if data.is_empty() { return status; }
    let Some(fd) = io.fds[1].as_ref() else {
        io.errf(format_args!("{}: write error: Bad file descriptor\n", cmd));
        return failure;
    };
    crate::builtins::before_fd_write(fd);
    match (&**fd).write_all(data) {
        Ok(()) => status,
        Err(e) => super::output_error(io, cmd, &e, failure),
    }
}

pub(super) fn write_text(io: &Io, cmd: &str, s: &str, status: i32, failure: i32) -> i32 {
    write_stdout(io, cmd, &crate::shell::decode_raw_bytes(s), status, failure)
}

/// `nproc [--all] [--ignore=N]` (GNU): honours OMP_NUM_THREADS / OMP_THREAD_LIMIT like GNU nproc.
#[inline(never)]
pub fn nproc_with_omp(args: &[String], io: &Io, omp: Option<&str>) -> i32 {
    let mut all = false;
    let mut ignore: usize = 0;
    let mut i = 0;
    let mut done = false;
    while i < args.len() {
        let opt = crate::fast::expand_option(&args[i], &["--all", "--ignore", "--help", "--version"]);
        let a = if done { args[i].as_str() } else { opt.as_ref() };
        if !done && a == "--" {
            done = true;
        } else if !done && a == "--all" {
            all = true;
        } else if !done && a.starts_with("--ignore=") {
            let v = &a["--ignore=".len()..];
            match v.trim_ascii_start().parse() {
                Ok(n) => ignore = n,
                Err(_) => {
                    err_val(io, "nproc", "invalid number:", v);
                    return 1;
                }
            }
        } else if !done && a == "--ignore" {
            i += 1;
            match args.get(i).and_then(|v| v.trim_ascii_start().parse().ok()) {
                Some(n) => ignore = n,
                None => {
                    err_val(io, "nproc", "invalid number:", args.get(i).map(|s| s.as_str()).unwrap_or(""));
                    return 1;
                }
            }
        } else if !done && a == "--help" {
            io.out("Usage: nproc [--all] [--ignore=N]\n");
            return 0;
        } else if !done && a == "--version" {
            io.out("nproc (flash-sh)\n");
            return 0;
        } else if !done && a.starts_with('-') && a != "-" {
            err_unrec_opt(io, "nproc", a);
            return 1;
        } else {
            err_extra(io, "nproc", a);
            return 1;
        }
        i += 1;
    }
    let mut n = if all {
        #[cfg(unix)]
        {
            let onln = unsafe { libc::sysconf(libc::_SC_NPROCESSORS_ONLN) };
            if onln > 0 {
                onln as usize
            } else {
                std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1)
            }
        }
        #[cfg(not(unix))]
        {
            std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1)
        }
    } else {
        std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1)
    };
    if !all {
        let parse_omp = |v: &str| {
            let digits = v.split(',').next()?.trim_ascii();
            if !digits.bytes().all(|b| b.is_ascii_digit()) { return None; }
            digits.parse::<usize>().ok().filter(|&x| x > 0)
        };
        let (num_s, lim_s) = match omp {
            Some(packed) => {
                let (a, b) = packed.split_once('\0').unwrap_or((packed, ""));
                ((!a.is_empty()).then(|| a.to_string()), (!b.is_empty()).then(|| b.to_string()))
            }
            None => (std::env::var("OMP_NUM_THREADS").ok(), std::env::var("OMP_THREAD_LIMIT").ok()),
        };
        if let Some(t) = num_s.as_deref().and_then(parse_omp) {
            n = t;
        }
        if let Some(l) = lim_s.as_deref().and_then(parse_omp) {
            n = n.min(l);
        }
    }
    let n = n.saturating_sub(ignore).max(1);
    write_text(io, "nproc", &format!("{}\n", n), 0, 1)
}

fn open_in(name: &str, io: &Io, cwd: &Path) -> std::io::Result<std::fs::File> {
    if let Some(fd) = if name == "-" { Some(0) } else { crate::shell::dev_std_fd(name) } {
        match io.get_fd(fd).map(|f| f.as_ref()).and_then(|f| f.try_clone().ok()) {
            Some(f) => Ok(f),
            None => Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "Bad file descriptor")),
        }
    } else {
        let p = crate::path::resolve(cwd, name);
        if p.is_dir() {
            return Err(std::io::Error::new(std::io::ErrorKind::IsADirectory, "Is a directory"));
        }
        let f = std::fs::File::open(&p)?;
        if f.metadata().is_ok_and(|m| m.is_dir()) {
            return Err(std::io::Error::new(std::io::ErrorKind::IsADirectory, "Is a directory"));
        }
        Ok(f)
    }
}

fn skip_cmp_in(f: &mut std::fs::File, skip: u64) -> std::io::Result<()> {
    use std::io::Seek;
    if skip == 0 {
        return Ok(());
    }
    if crate::builtins::is_seekable_file(f) {
        f.seek(std::io::SeekFrom::Current(skip as i64))?;
        return Ok(());
    }
    let mut rem = skip;
    let mut buf = [0u8; 8192];
    while rem > 0 {
        let want = (rem as usize).min(buf.len());
        let n = f.read(&mut buf[..want])?;
        if n == 0 {
            break;
        }
        rem -= n as u64;
    }
    Ok(())
}

fn parse_cmp_u64(t: &str) -> Option<u64> {
    let s = t.trim_start_matches(|c: char| c.is_ascii_whitespace());
    if s.is_empty() {
        return None;
    }
    let (neg, s) = if let Some(r) = s.strip_prefix('-') {
        (true, r)
    } else if let Some(r) = s.strip_prefix('+') {
        (false, r)
    } else {
        (false, s)
    };
    if s.is_empty() {
        return None;
    }
    let bs = s.as_bytes();
    let (n, rest) = if (s.starts_with("0x") || s.starts_with("0X")) && bs.len() > 2 && bs[2].is_ascii_hexdigit() {
        let end = 2 + bs[2..].iter().take_while(|b| b.is_ascii_hexdigit()).count();
        (u64::from_str_radix(&s[2..end], 16).ok()?, &s[end..])
    } else if (s.starts_with("0b") || s.starts_with("0B")) && bs.len() > 2 && matches!(bs[2], b'0' | b'1') {
        let end = 2 + bs[2..].iter().take_while(|b| matches!(b, b'0' | b'1')).count();
        (u64::from_str_radix(&s[2..end], 2).ok()?, &s[end..])
    } else if bs[0] == b'0' && bs.len() > 1 && bs[1].is_ascii_digit() {
        let end = 1 + bs[1..].iter().take_while(|b| b.is_ascii_digit()).count();
        if !bs[1..end].iter().all(|b| matches!(b, b'0'..=b'7')) {
            return None;
        }
        (u64::from_str_radix(&s[1..end], 8).ok()?, &s[end..])
    } else if bs[0].is_ascii_digit() {
        let end = bs.iter().take_while(|b| b.is_ascii_digit()).count();
        (s[..end].parse::<u64>().ok()?, &s[end..])
    } else {
        // Bare unit suffix without leading digits (e.g. `K`, `kB`, `MiB`) implies 1 * unit.
        (1u64, s)
    };
    let mult: u64 = match rest {
        "" if bs[0].is_ascii_digit() => 1,
        "kB" | "KB" => 1_000,
        "k" | "K" | "KiB" | "kiB" => 1_024,
        "MB" => 1_000_000,
        "M" | "MiB" => 1_024 * 1_024,
        "GB" => 1_000_000_000,
        "G" | "GiB" => 1_024u64.pow(3),
        "TB" => 1_000_000_000_000,
        "T" | "TiB" => 1_024u64.pow(4),
        "PB" => 1_000_000_000_000_000,
        "P" | "PiB" => 1_024u64.pow(5),
        "EB" => 1_000_000_000_000_000_000,
        "E" | "EiB" => 1_024u64.pow(6),
        _ => return None,
    };
    let val = n.checked_mul(mult)?;
    if (neg && val != 0) || val > i64::MAX as u64 {
        return None;
    }
    Some(val)
}

/// `cmp [-s|--silent|--quiet] [-l|--verbose] [-b|--print-bytes] [-n|--bytes=LIMIT] FILE1 [FILE2 [SKIP1 [SKIP2]]]`
/// Exit 0 same, 1 different, 2 trouble.
fn parse_cmp_skip(s: &str) -> Option<(u64, u64)> {
    if let Some((a, b)) = s.split_once(':') {
        Some((parse_cmp_u64(a)?, parse_cmp_u64(b)?))
    } else {
        let n = parse_cmp_u64(s)?;
        Some((n, n))
    }
}

#[inline(never)]
pub fn cmp_with_locale(args: &[String], io: &Io, cwd: &Path, c_locale: bool) -> i32 {
    let mut silent = false;
    let mut verbose = false;
    let mut bytes = false;
    let mut limit: Option<u64> = None;
    let mut skip1: u64 = 0;
    let mut skip2: u64 = 0;
    let mut files: Vec<String> = vec![];
    let mut opts_done = false;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        if !opts_done && a.starts_with('-') && a.len() > 1 {
            if a == "--" {
                opts_done = true;
            } else if a == "--help" {
                return write_stdout(io, "cmp", b"Usage: cmp [OPTION]... FILE1 [FILE2 [SKIP1 [SKIP2]]]\nCompare two files byte by byte.\n", 0, 2);
            } else if a == "--version" {
                return write_stdout(io, "cmp", b"cmp (flash-sh)\n", 0, 2);
            } else if a == "--silent" || a == "--quiet" {
                silent = true;
            } else if a == "--verbose" {
                verbose = true;
            } else if a == "--print-bytes" {
                bytes = true;
            } else if let Some(v) = a.strip_prefix("--ignore-initial=").map(str::to_owned).or_else(|| (a == "--ignore-initial").then(|| it.next().cloned()).flatten()) {
                match parse_cmp_skip(&v) {
                    Some((s1, s2)) => { skip1 = skip1.max(s1); skip2 = skip2.max(s2); }
                    None => { err_val(io, "cmp", "invalid --ignore-initial value", &v); return 2; }
                }
            } else if let Some(v) = a.strip_prefix("--bytes=").map(str::to_owned).or_else(|| (a == "--bytes").then(|| it.next().cloned()).flatten()) {
                match parse_cmp_u64(&v) {
                    Some(n) => limit = Some(limit.map_or(n, |cur| cur.min(n))),
                    None => { err_val(io, "cmp", "invalid --bytes value", &v); return 2; }
                }
            } else if !a.starts_with("--") {
                let bs = a.as_bytes();
                let mut k = 1;
                while k < bs.len() {
                    match bs[k] {
                        b's' => silent = true,
                        b'l' => verbose = true,
                        b'b' => bytes = true,
                        b'i' => {
                            let Some(v) = (k + 1 < bs.len()).then(|| &a[k + 1..]).or_else(|| it.next().map(String::as_str)) else {
                                io.err("cmp: option requires an argument -- 'i'\n");
                                return 2;
                            };
                            match parse_cmp_skip(v) {
                                Some((s1, s2)) => { skip1 = skip1.max(s1); skip2 = skip2.max(s2); }
                                None => { err_val(io, "cmp", "invalid --ignore-initial value", v); return 2; }
                            }
                            break;
                        }
                        b'n' => {
                            let Some(v) = (k + 1 < bs.len()).then(|| &a[k + 1..]).or_else(|| it.next().map(String::as_str)) else {
                                io.err("cmp: option requires an argument -- 'n'\n");
                                return 2;
                            };
                            match parse_cmp_u64(v) {
                                Some(n) => limit = Some(limit.map_or(n, |cur| cur.min(n))),
                                None => { err_val(io, "cmp", "invalid --bytes value", v); return 2; }
                            }
                            break;
                        }
                        _ => {
                            err_unrec_opt(io, "cmp", a);
                            return 2;
                        }
                    }
                    k += 1;
                }
            } else {
                err_unrec_opt(io, "cmp", a);
                return 2;
            }
        } else {
            files.push(a.clone());
        }
    }
    if silent && verbose {
        io.err("cmp: options -l and -s are incompatible\n");
        return 2;
    }
    if files.is_empty() || files.len() > 4 {
        err_msg(io, "cmp", if files.is_empty() { "missing operand" } else { "extra operand" });
        return 2;
    }
    if files.len() >= 3 {
        match parse_cmp_u64(&files[2]) {
            Some(s1) => skip1 = skip1.max(s1),
            None => { err_val(io, "cmp", "invalid --ignore-initial value", &files[2]); return 2; }
        }
    }
    if files.len() == 4 {
        match parse_cmp_u64(&files[3]) {
            Some(s2) => skip2 = skip2.max(s2),
            None => { err_val(io, "cmp", "invalid --ignore-initial value", &files[3]); return 2; }
        }
    }
    if files.len() == 1 {
        files.push("-".into());
    }
    let (n1, n2) = (files[0].clone(), files[1].clone());
    // With two "-" operands, the second seek advances the same open
    // file description. Pipes and identical starting offsets compare equal.
    let shared = n1 == "-" && n2 == "-";
    if shared && (skip1 == skip2
        || !io.fds[0].as_deref().is_some_and(crate::builtins::is_seekable_file)) {
        return 0;
    }
    let mut i1 = match open_in(&n1, io, cwd) {
        Ok(r) => r,
        Err(e) => {
            if !silent || e.kind() == std::io::ErrorKind::IsADirectory {
                err_io(io, "cmp", &n1, &e);
            }
            return 2;
        }
    };
    let mut i2 = match open_in(&n2, io, cwd) {
        Ok(r) => r,
        Err(e) => {
            if !silent || e.kind() == std::io::ErrorKind::IsADirectory {
                err_io(io, "cmp", &n2, &e);
            }
            return 2;
        }
    };
    if let Err(e) = skip_cmp_in(&mut i1, skip1) {
        err_io(io, "cmp", &n1, &e);
        return 2;
    }
    // Only the first seek takes effect when the second offset is zero.
    if shared && skip2 == 0 { return 0; }
    let remaining = |f: &mut std::fs::File| -> Option<u64> {
        // Different remaining lengths settle a silent comparison without
        // reading either file. A pipe has no usable length.
        use std::io::Seek;
        if !crate::builtins::is_seekable_file(f) { return None; }
        let len = f.metadata().ok()?.len();
        Some(len.saturating_sub(f.stream_position().ok()?).min(limit.unwrap_or(u64::MAX)))
    };
    let first = if silent || verbose { remaining(&mut i1) } else { None };
    if let Err(e) = skip_cmp_in(&mut i2, skip2) {
        err_io(io, "cmp", &n2, &e);
        return 2;
    }
    let second = if silent || verbose { remaining(&mut i2) } else { None };
    if silent {
        if let (Some(a), Some(b)) = (first, second) {
            if a != b { return 1; }
        }
    }
    let width = if verbose {
        // GNU uses the smallest known bound, defaulting to signed off_t
        // for two pipes. Our <(...) is backed by a private temporary file.
        let mut bound = limit.unwrap_or(i64::MAX as u64);
        for (name, size) in [(&n1, first), (&n2, second)] {
            if let Some(size) = size {
                if !is_cmp_process_substitution(name) { bound = bound.min(size); }
            }
        }
        bound.max(1).ilog10() as usize + 1
    } else { 0 };
    let rc = cmp_readers(&mut i1, &mut i2, &n1, &n2, silent, width, bytes, limit, c_locale, io);
    if shared {
        // GNU cmp reports a second close of stdin once it reaches the read
        // loop. Reproduce that status without closing the shell's descriptor.
        err_msg(io, "cmp", "-: Bad file descriptor");
        return 2;
    }
    rc
}

// Match only the absolute paths generated by expand::process_subst, even
// when the applet runs in a child without the shell's temporary file list.
fn is_cmp_process_substitution(name: &str) -> bool {
    let path = Path::new(name);
    if !path.has_root() { return false; }
    let Some(stem) = path.file_name().and_then(|s| s.to_str())
        .and_then(|s| s.strip_prefix("flash-sh-")).and_then(|s| s.strip_suffix(".ps")) else {
        return false;
    };
    let mut parts = stem.split('-');
    parts.next().is_some_and(|s| s.parse::<u32>().is_ok())
        && parts.next().is_some_and(|s| s.parse::<u64>().is_ok())
        && parts.next().is_some_and(|s| s.len() == 12 && s.bytes().all(|b| b.is_ascii_alphanumeric()))
        && parts.next().is_none()
}

fn cmp_write_out(io: &Io, s: &str) -> Result<(), i32> {
    use std::io::Write;
    // GNU cmp treats closed stdout like a silent comparison. A real
    // output failure (e.g. a full disk) still reports trouble.
    let Some(mut f) = io.fds[1].as_deref() else { return Err(1) };
    if let Err(e) = f.write_all(&crate::shell::decode_raw_bytes(s)) {
        #[cfg(windows)]
        let closed = e.raw_os_error() == Some(windows_sys::Win32::Foundation::ERROR_INVALID_HANDLE as i32);
        #[cfg(unix)]
        let closed = e.raw_os_error() == Some(libc::EBADF);
        if closed { return Err(1); }
        if e.kind() == std::io::ErrorKind::BrokenPipe || e.raw_os_error() == Some(232) { return Err(141); }
        io.errf(format_args!("cmp: standard output: {}\n", crate::shell::io_err_text(&e)));
        return Err(2);
    }
    Ok(())
}

#[inline(never)]
#[allow(clippy::too_many_arguments)]
fn cmp_readers(
    r1: &mut dyn Read,
    r2: &mut dyn Read,
    n1: &str,
    n2: &str,
    silent: bool,
    width: usize,
    bytes: bool,
    limit: Option<u64>,
    c_locale: bool,
    io: &Io,
) -> i32 {
    use std::fmt::Write as _;
    let verbose = width != 0;
    let mut out = String::new();
    let (mut byte, mut line) = (0u64, 1u64);
    let mut differ = false;
    let cap = if cfg!(windows) { 64 * 1024 } else { 128 * 1024 };
    let (mut b1, mut b2) = (vec![0u8; cap], vec![0u8; cap]);
    let (mut p1, mut l1, mut p2, mut l2) = (0usize, 0usize, 0usize, 0usize);
    let mut last = 0u8;
    loop {
        let want = (limit.unwrap_or(u64::MAX) - byte).min(cap as u64) as usize;
        if want == 0 { break; }
        if p1 == l1 {
            p1 = 0;
            l1 = match r1.read(&mut b1[..want]) {
                Ok(n) => n,
                Err(e) => { err_io(io, "cmp", n1, &e); return 2; }
            };
        }
        if p2 == l2 {
            p2 = 0;
            l2 = match r2.read(&mut b2[..want]) {
                Ok(n) => n,
                Err(e) => { err_io(io, "cmp", n2, &e); return 2; }
            };
        }
        if l1 == 0 || l2 == 0 {
            if l1 == l2 {
                break;
            }
            if !silent {
                let short = if l1 == 0 { n1 } else { n2 };
                let (lq, rq) = if c_locale { ("'", "'") } else { ("\u{2018}", "\u{2019}") };
                if byte == 0 {
                    io.errf(format_args!("cmp: EOF on {}{}{} which is empty\n", lq, short, rq));
                } else if verbose {
                    io.errf(format_args!("cmp: EOF on {}{}{} after byte {}\n", lq, short, rq, byte));
                } else if last == b'\n' {
                    io.errf(format_args!("cmp: EOF on {}{}{} after byte {}, line {}\n", lq, short, rq, byte, line - 1));
                } else {
                    io.errf(format_args!("cmp: EOF on {}{}{} after byte {}, in line {}\n", lq, short, rq, byte, line));
                }
            }
            if !out.is_empty() {
                if let Err(rc) = cmp_write_out(io, &out) {
                    return rc;
                }
            }
            return 1;
        }
        let take = (l1 - p1).min(l2 - p2);
        let s1 = &b1[p1..p1 + take];
        let s2 = &b2[p2..p2 + take];
        if s1 == s2 {
            if !silent && !verbose {
                line += memchr::memchr_iter(b'\n', s1).count() as u64;
            }
            last = s1[take - 1];
            byte += take as u64;
            p1 += take;
            p2 += take;
            continue;
        }
        for i in 0..take {
            let (c1, c2) = (s1[i], s2[i]);
            byte += 1;
            if c1 != c2 {
                differ = true;
                if silent {
                    return 1;
                }
                if verbose {
                    if bytes {
                        let _ = writeln!(out, "{:width$} {:3o} {:<4} {:3o} {}", byte, c1, show(c1), c2, show(c2));
                    } else {
                        let _ = writeln!(out, "{:width$} {:3o} {:3o}", byte, c1, c2);
                    }
                    if out.len() >= 16384 {
                        if let Err(rc) = cmp_write_out(io, &out) {
                            return rc;
                        }
                        out.clear();
                    }
                } else {
                    if bytes {
                        let _ = writeln!(out, "{} {} differ: byte {}, line {} is {:3o} {} {:3o} {}", n1, n2, byte, line, c1, show(c1), c2, show(c2));
                    } else {
                        let _ = writeln!(out, "{} {} differ: {} {}, line {}", n1, n2, unit_word(c_locale), byte, line);
                    }
                    if let Err(rc) = cmp_write_out(io, &out) {
                        return rc;
                    }
                    return 1;
                }
            }
            if c1 == b'\n' {
                line += 1;
            }
            last = c1;
        }
        p1 += take;
        p2 += take;
    }
    if !out.is_empty() {
        if let Err(rc) = cmp_write_out(io, &out) {
            return rc;
        }
    }
    if differ { 1 } else { 0 }
}

/// `cmp -b` character display: printable as is, others as GNU's ^X / M-x notation.
fn show(b: u8) -> String {
    let mut s = String::new();
    let mut c = b;
    if c >= 128 {
        s.push_str("M-");
        c -= 128;
    }
    if c < 32 {
        s.push('^');
        s.push((c + 64) as char);
    } else if c == 127 {
        s.push_str("^?");
    } else {
        s.push(c as char);
    }
    s
}

fn unit_word(c_locale: bool) -> &'static str {
    if c_locale { "char" } else { "byte" }
}
