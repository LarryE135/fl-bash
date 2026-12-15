//! Small applets (`nproc`, `cmp`), runnable both in-process via `&Io` and as standalone applets.
use crate::shell::Io;
use std::io::{BufReader, Read, Write};
use std::path::Path;

/// `nproc [--all] [--ignore=N]` (GNU): honours OMP_NUM_THREADS / OMP_THREAD_LIMIT like GNU nproc.
pub fn nproc(args: &[String], io: &Io) -> i32 {
    let mut all = false;
    let mut ignore: usize = 0;
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        if a == "--all" {
            all = true;
        } else if let Some(v) = a.strip_prefix("--ignore=") {
            match v.parse() {
                Ok(n) => ignore = n,
                Err(_) => {
                    io.errf(format_args!("nproc: invalid number: '{}'\n", v));
                    return 1;
                }
            }
        } else if a == "--ignore" {
            i += 1;
            match args.get(i).and_then(|v| v.parse().ok()) {
                Some(n) => ignore = n,
                None => {
                    io.errf(format_args!("nproc: invalid number: '{}'\n", args.get(i).map(|s| s.as_str()).unwrap_or("")));
                    return 1;
                }
            }
        } else if a == "--help" {
            io.out("Usage: nproc [--all] [--ignore=N]\n");
            return 0;
        } else if a == "--version" {
            io.out("nproc (flash-sh)\n");
            return 0;
        } else {
            io.errf(format_args!("nproc: extra operand '{}'\n", a));
            return 1;
        }
        i += 1;
    }
    let mut n = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1);
    if !all {
        let env_n = |k: &str| std::env::var(k).ok().and_then(|v| v.split(',').next().and_then(|x| x.trim().parse::<usize>().ok())).filter(|&x| x > 0);
        if let Some(t) = env_n("OMP_NUM_THREADS") {
            n = t;
        }
        if let Some(l) = env_n("OMP_THREAD_LIMIT") {
            n = n.min(l);
        }
    }
    let n = n.saturating_sub(ignore).max(1);
    io.outf(format_args!("{}\n", n));
    0
}

fn open_in(name: &str, io: &Io, cwd: &Path) -> std::io::Result<Box<dyn Read>> {
    if name == "-" {
        match io.fds[0].as_deref().and_then(|f| f.try_clone().ok()) {
            Some(f) => Ok(Box::new(f)),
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
        Ok(Box::new(f))
    }
}

fn parse_cmp_u64(t: &str) -> Option<u64> {
    let (num, mult) = if let Some(p) = t.strip_suffix("KiB").or_else(|| t.strip_suffix('K')) {
        (p, 1024u64)
    } else if let Some(p) = t.strip_suffix("KB") {
        (p, 1000u64)
    } else if let Some(p) = t.strip_suffix("MiB").or_else(|| t.strip_suffix('M')) {
        (p, 1024 * 1024)
    } else if let Some(p) = t.strip_suffix("MB") {
        (p, 1_000_000)
    } else {
        (t, 1)
    };
    let n = if let Some(h) = num.strip_prefix("0x").or_else(|| num.strip_prefix("0X")) {
        u64::from_str_radix(h, 16).ok()?
    } else if num.len() > 1 && num.starts_with('0') && num.bytes().all(|b| matches!(b, b'0'..=b'7')) {
        u64::from_str_radix(&num[1..], 8).ok()?
    } else {
        num.parse::<u64>().ok()?
    };
    n.checked_mul(mult)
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
pub fn cmp(args: &[String], io: &Io, cwd: &Path) -> i32 {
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
            } else if a == "--silent" || a == "--quiet" {
                silent = true;
            } else if a == "--verbose" {
                verbose = true;
            } else if a == "--print-bytes" {
                bytes = true;
            } else if let Some(v) = a.strip_prefix("--ignore-initial=").map(str::to_owned).or_else(|| (a == "--ignore-initial").then(|| it.next().cloned()).flatten()) {
                match parse_cmp_skip(&v) {
                    Some((s1, s2)) => { skip1 = skip1.max(s1); skip2 = skip2.max(s2); }
                    None => { io.errf(format_args!("cmp: invalid --ignore-initial value '{}'\n", v)); return 2; }
                }
            } else if let Some(v) = a.strip_prefix("--bytes=").map(str::to_owned).or_else(|| (a == "--bytes").then(|| it.next().cloned()).flatten()) {
                match parse_cmp_u64(&v) {
                    Some(n) => limit = Some(limit.map_or(n, |cur| cur.min(n))),
                    None => { io.errf(format_args!("cmp: invalid --bytes value '{}'\n", v)); return 2; }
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
                                None => { io.errf(format_args!("cmp: invalid --ignore-initial value '{}'\n", v)); return 2; }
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
                                None => { io.errf(format_args!("cmp: invalid --bytes value '{}'\n", v)); return 2; }
                            }
                            break;
                        }
                        _ => {
                            crate::applets::err_unrec_opt(io, "cmp", a);
                            return 2;
                        }
                    }
                    k += 1;
                }
            } else {
                crate::applets::err_unrec_opt(io, "cmp", a);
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
        io.errf(format_args!("cmp: {}\n", if files.is_empty() { "missing operand" } else { "extra operand" }));
        return 2;
    }
    if files.len() >= 3 {
        match parse_cmp_u64(&files[2]) {
            Some(s1) => skip1 = skip1.max(s1),
            None => { io.errf(format_args!("cmp: invalid --ignore-initial value '{}'\n", files[2])); return 2; }
        }
    }
    if files.len() == 4 {
        match parse_cmp_u64(&files[3]) {
            Some(s2) => skip2 = skip2.max(s2),
            None => { io.errf(format_args!("cmp: invalid --ignore-initial value '{}'\n", files[3])); return 2; }
        }
    }
    if files.len() == 1 {
        files.push("-".into());
    }
    let (n1, n2) = (files[0].clone(), files[1].clone());
    // Both operands are stdin: compare against a single buffered copy (or identical if same skip).
    if n1 == "-" && n2 == "-" {
        if skip1 == skip2 {
            return 0;
        }
        let mut buf = Vec::new();
        match open_in("-", io, cwd).and_then(|mut r| r.read_to_end(&mut buf)) {
            Ok(_) => {}
            Err(e) => {
                if !silent { io.errf(format_args!("cmp: -: {}\n", crate::shell::io_err_text(&e))); }
                return 2;
            }
        }
        let s1 = &buf[(skip1 as usize).min(buf.len())..];
        let s2 = &buf[(skip2 as usize).min(buf.len())..];
        let mut r1 = std::io::Cursor::new(s1);
        let mut r2 = std::io::Cursor::new(s2);
        return cmp_readers(&mut r1, &mut r2, &n1, &n2, silent, verbose, bytes, limit, io);
    }
    let mut r1 = match open_in(&n1, io, cwd) {
        Ok(r) => BufReader::with_capacity(64 * 1024, r),
        Err(e) => {
            if !silent || e.kind() == std::io::ErrorKind::IsADirectory {
                io.errf(format_args!("cmp: {}: {}\n", n1, crate::shell::io_err_text(&e)));
            }
            return 2;
        }
    };
    let mut r2 = match open_in(&n2, io, cwd) {
        Ok(r) => BufReader::with_capacity(64 * 1024, r),
        Err(e) => {
            if !silent || e.kind() == std::io::ErrorKind::IsADirectory {
                io.errf(format_args!("cmp: {}: {}\n", n2, crate::shell::io_err_text(&e)));
            }
            return 2;
        }
    };
    if skip1 > 0 {
        if let Err(e) = std::io::copy(&mut (&mut r1).take(skip1), &mut std::io::sink()) {
            io.errf(format_args!("cmp: {}: {}\n", n1, crate::shell::io_err_text(&e)));
            return 2;
        }
    }
    if skip2 > 0 {
        if let Err(e) = std::io::copy(&mut (&mut r2).take(skip2), &mut std::io::sink()) {
            io.errf(format_args!("cmp: {}: {}\n", n2, crate::shell::io_err_text(&e)));
            return 2;
        }
    }
    cmp_readers(&mut r1, &mut r2, &n1, &n2, silent, verbose, bytes, limit, io)
}

#[allow(clippy::too_many_arguments)]
fn cmp_readers<R1: Read, R2: Read>(
    r1: &mut R1,
    r2: &mut R2,
    n1: &str,
    n2: &str,
    silent: bool,
    verbose: bool,
    bytes: bool,
    limit: Option<u64>,
    io: &Io,
) -> i32 {
    let out_fd = match io.fds[1].as_deref() {
        Some(f) => f,
        None => return 2,
    };
    let mut out = std::io::BufWriter::with_capacity(64 * 1024, out_fd);
    let (mut byte, mut line) = (0u64, 1u64);
    let mut differ = false;
    let mut b1 = [0u8; 1];
    let mut b2 = [0u8; 1];
    let mut last = 0u8;
    loop {
        if limit.is_some_and(|m| byte >= m) {
            break;
        }
        let g1 = match r1.read(&mut b1) {
            Ok(n) => n,
            Err(e) => {
                io.errf(format_args!("cmp: {}: {}\n", n1, crate::shell::io_err_text(&e)));
                return 2;
            }
        };
        let g2 = match r2.read(&mut b2) {
            Ok(n) => n,
            Err(e) => {
                io.errf(format_args!("cmp: {}: {}\n", n2, crate::shell::io_err_text(&e)));
                return 2;
            }
        };
        if g1 == 0 || g2 == 0 {
            if g1 == g2 {
                break;
            }
            if !silent {
                let short = if g1 == 0 { &n1 } else { &n2 };
                if byte == 0 {
                    io.errf(format_args!("cmp: EOF on {} which is empty\n", short));
                } else if last == b'\n' {
                    io.errf(format_args!("cmp: EOF on {} after byte {}, line {}\n", short, byte, line - 1));
                } else {
                    io.errf(format_args!("cmp: EOF on {} after byte {}, in line {}\n", short, byte, line));
                }
            }
            let _ = out.flush();
            return 1;
        }
        byte += 1;
        if b1[0] != b2[0] {
            differ = true;
            if silent {
                return 1;
            }
            if verbose {
                if bytes {
                    let _ = writeln!(out, "{} {:3o} {:<4} {:3o} {}", byte, b1[0], show(b1[0]), b2[0], show(b2[0]));
                } else {
                    let _ = writeln!(out, "{} {:3o} {:3o}", byte, b1[0], b2[0]);
                }
            } else {
                if bytes {
                    let _ = writeln!(out, "{} {} differ: byte {}, line {} is {:3o} {} {:3o} {}", n1, n2, byte, line, b1[0], show(b1[0]), b2[0], show(b2[0]));
                } else {
                    let _ = writeln!(out, "{} {} differ: {} {}, line {}", n1, n2, unit_word(), byte, line);
                }
                let _ = out.flush();
                return 1;
            }
        }
        if b1[0] == b'\n' {
            line += 1;
        }
        last = b1[0];
    }
    let _ = out.flush();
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

fn unit_word() -> &'static str {
    let loc = ["LC_ALL", "LC_MESSAGES", "LANG"].iter().find_map(|k| std::env::var(k).ok().filter(|v| !v.is_empty()));
    match loc.as_deref() {
        Some("C") | Some("POSIX") => "char",
        Some(_) => "byte",
        None if crate::path::IS_WIN => "byte",
        None => "char",
    }
}
