//! Lean, zero-extra-dep, in-process text & utility applets:
//! `cat`, `head`, `tail`, `wc`, `sort`, `uniq`, `cut`, `tr`, `tee`, `tac`, `paste`, `comm`,
//! `nl`, `fold`, `join`, `split`, `shuf`, `base64`, `od`, `seq`, `expr`, `basename`, `dirname`, `yes`.
use crate::applets::grep::{bre_to_ere, ere_to_rust};
use crate::path;
use crate::shell::Io;
use std::cmp::Ordering;
use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, BufWriter, ErrorKind, Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

const SIGPIPE: i32 = 141;

fn io_err(e: &std::io::Error) -> String {
    crate::shell::io_err_text(e)
}

fn is_broken(e: &std::io::Error) -> bool {
    e.kind() == std::io::ErrorKind::BrokenPipe || e.raw_os_error() == Some(232)
}

fn finish_w(r: std::io::Result<()>, ok: i32) -> i32 {
    match r {
        Ok(()) => ok,
        Err(e) if is_broken(&e) || e.kind() == std::io::ErrorKind::WriteZero => SIGPIPE,
        Err(_) => 1,
    }
}

// On Windows an ordinary File::open cannot return a directory handle. Only
// inspect the path on access denied; Unix can open directories successfully.
fn input_file(name: &str, io: &Io, cwd: &Path) -> std::io::Result<File> {
    if name == "-" {
        return io.fds[0].as_deref().ok_or(ErrorKind::NotConnected)?.try_clone();
    }
    let p = path::resolve(cwd, name);
    match File::open(&p) {
        #[cfg(windows)]
        Err(e) if e.kind() == ErrorKind::PermissionDenied && p.is_dir() => Err(ErrorKind::IsADirectory.into()),
        #[cfg(not(windows))]
        Ok(f) if f.metadata().is_ok_and(|m| m.is_dir()) => Err(ErrorKind::IsADirectory.into()),
        result => result,
    }
}

fn open_reader(name: &str, io: &Io, cwd: &Path, cmd: &str) -> Result<File, ErrorKind> {
    input_file(name, io, cwd).map_err(|e| {
        let why = if name == "-" { "Bad file descriptor".into() } else { io_err(&e) };
        io.errf(format_args!("{}: {}: {}\n", cmd, name, why));
        e.kind()
    })
}

fn read_contents(mut f: &File, name: &str, io: &Io, cmd: &str) -> Result<Vec<u8>, ()> {
    let cap = f.metadata().ok().filter(|m| m.is_file())
        .map_or(0, |m| (m.len() as usize).min(256 * 1024 * 1024));
    let mut buf = Vec::with_capacity(cap.saturating_add(1));
    f.read_to_end(&mut buf).map_err(|e| io.errf(format_args!("{}: {}: {}\n", cmd, name, io_err(&e))))?;
    Ok(buf)
}

fn read_all_input(name: &str, io: &Io, cwd: &Path, cmd: &str) -> Result<Vec<u8>, ()> {
    if name == "-" {
        let f = io.fds[0].as_deref().ok_or_else(|| io.errf(format_args!("{}: -: Bad file descriptor\n", cmd)))?;
        return read_contents(f, name, io, cmd);
    }
    read_contents(&open_reader(name, io, cwd, cmd).map_err(|_| ())?, name, io, cmd)
}

#[inline(never)]
fn out_writer(io: &Io) -> Option<BufWriter<&File>> {
    io.fds[1].as_deref().map(|f| BufWriter::with_capacity(64 * 1024, f))
}

#[inline(never)]
fn parse_size_u64_ex(s: &str, clamp: bool) -> Option<u64> {
    let s = s.trim();
    if s.is_empty() { return None; }
    let (num, mult) = if let Some(r) = s.strip_suffix("KB") { (r, 1000u64) }
        else if let Some(r) = s.strip_suffix("MB") { (r, 1_000_000) }
        else if let Some(r) = s.strip_suffix("GB") { (r, 1_000_000_000) }
        else if let Some(r) = s.strip_suffix("KiB").or_else(|| s.strip_suffix('K')).or_else(|| s.strip_suffix('k')) { (r, 1024) }
        else if let Some(r) = s.strip_suffix("MiB").or_else(|| s.strip_suffix('M')).or_else(|| s.strip_suffix('m')) { (r, 1024 * 1024) }
        else if let Some(r) = s.strip_suffix("GiB").or_else(|| s.strip_suffix('G')).or_else(|| s.strip_suffix('g')) { (r, 1024 * 1024 * 1024) }
        else if let Some(r) = s.strip_suffix('b') { (r, 512) }
        else { (s, 1) };
    if num.is_empty() || !num.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    match num.parse::<u64>() {
        Ok(n) => if clamp { Some(n.saturating_mul(mult)) } else { n.checked_mul(mult) },
        Err(_) if clamp => Some(u64::MAX),
        Err(_) => None,
    }
}

fn parse_size_u64(s: &str) -> Option<u64> {
    parse_size_u64_ex(s, false)
}

fn parse_obsolete_count(s: &str) -> Option<(u64, bool, Option<bool>)> {
    let split = s.bytes().take_while(|b| b.is_ascii_digit()).count();
    if split == 0 { return None; }
    let mut n = s[..split].parse::<u64>().unwrap_or(u64::MAX);
    let mut by_bytes = false;
    let mut qv: Option<bool> = None; // Some(true)=quiet, Some(false)=verbose
    for b in s[split..].bytes() {
        match b {
            b'b' => n = n.saturating_mul(512),
            b'k' => n = n.saturating_mul(1024),
            b'm' => n = n.saturating_mul(1024 * 1024),
            b'c' => by_bytes = true,
            b'l' => by_bytes = false,
            b'q' => qv = Some(true),
            b'v' => qv = Some(false),
            _ => return None,
        }
    }
    Some((n, by_bytes, qv))
}

#[inline(never)]
fn split_records<'a>(data: &'a [u8], sep: u8) -> Vec<&'a [u8]> {
    if data.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::with_capacity((data.len() / 32).clamp(16, 1 << 20));
    let mut start = 0;
    for i in memchr::memchr_iter(sep, data) {
        out.push(&data[start..i]);
        start = i + 1;
    }
    if start < data.len() {
        out.push(&data[start..]);
    }
    out
}

// ========================================================================= cat

#[inline(never)]
fn cat_plain(files: &[&str], io: &Io, cwd: &Path, mut out_fd: &File) -> i32 {
    let mut st = 0;
    let mut stack_buf = [0u8; 4096];
    let mut heap_buf: Vec<u8> = Vec::new();
    for &f in files {
        let mut rd = match open_reader(f, io, cwd, "cat") { Ok(r) => r, Err(_) => { st = 1; continue; } };
        loop {
            let slice: &mut [u8] = if heap_buf.is_empty() { &mut stack_buf } else { &mut heap_buf };
            let n = match rd.read(slice) {
                Ok(0) => break,
                Ok(n) => n,
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(e) => { crate::applets::err_io(io, "cat", f, &e); st = 1; break; }
            };
            if let Err(e) = out_fd.write_all(&slice[..n]) {
                return finish_w(Err(e), st);
            }
            if heap_buf.is_empty() && n == stack_buf.len() {
                heap_buf.resize(256 * 1024, 0);
            }
        }
    }
    st
}

#[inline(never)]
pub fn cat(args: &[String], io: &Io, cwd: &Path) -> i32 {
    let (mut number, mut nonblank, mut squeeze, mut show_ends, mut show_tabs, mut show_nonprint) = (false, false, false, false, false, false);
    let mut files = Vec::new();
    let mut done = false;
    for a in args {
        if !done && a == "--" { done = true; }
        else if !done && a.starts_with('-') && a != "-" {
            match a.as_str() {
                "--number" => number = true,
                "--number-nonblank" => nonblank = true,
                "--squeeze-blank" => squeeze = true,
                "--show-ends" => show_ends = true,
                "--show-tabs" => show_tabs = true,
                "--show-nonprinting" => show_nonprint = true,
                "--show-all" => { show_ends = true; show_tabs = true; show_nonprint = true; }
                s if !s.starts_with("--") => {
                    for c in s[1..].chars() {
                        match c {
                            'n' => number = true,
                            'b' => nonblank = true,
                            's' => squeeze = true,
                            'E' => show_ends = true,
                            'T' => show_tabs = true,
                            'v' => show_nonprint = true,
                            'A' => { show_ends = true; show_tabs = true; show_nonprint = true; }
                            'e' => { show_ends = true; show_nonprint = true; }
                            't' => { show_tabs = true; show_nonprint = true; }
                            'u' => {}
                            _ => { crate::applets::err_invalid_opt(io, "cat", c); return 1; }
                        }
                    }
                }
                _ => { crate::applets::err_unrec_opt(io, "cat", a); return 1; }
            }
        } else {
            files.push(a.as_str());
        }
    }
    if files.is_empty() { files.push("-"); }
    let out_fd = match io.fds[1].as_deref() { Some(f) => f, None => return 1 };
    let plain = !(number || nonblank || squeeze || show_ends || show_tabs || show_nonprint);
    if plain {
        return cat_plain(&files, io, cwd, out_fd);
    }
    let mut st = 0;
    let mut out = match out_writer(io) { Some(w) => w, None => return 1 };
    let mut line_no = 1u64;
    let mut at_bol = true;
    let mut prev_blank = false;
    let mut pending_cr = false;
    let cr_to_caret = show_ends && !show_nonprint;
    let mut buf = [0u8; 8192];
    for f in files {
        let mut rd = match open_reader(f, io, cwd, "cat") { Ok(r) => r, Err(_) => { st = 1; continue; } };
        loop {
            let n = match rd.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => n,
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(e) => { crate::applets::err_io(io, "cat", f, &e); st = 1; break; }
            };
            let r = (|| -> std::io::Result<()> {
                let chunk = &buf[..n];
                let mut p = 0;
                while p < chunk.len() {
                    let b = chunk[p];
                    if b == b'\n' {
                        if at_bol {
                            if squeeze && prev_blank { p += 1; continue; }
                            prev_blank = true;
                            if number && !nonblank {
                                write!(out, "{:6}\t", line_no)?;
                                line_no += 1;
                            }
                        } else {
                            prev_blank = false;
                        }
                        if pending_cr {
                            out.write_all(b"^M")?;
                            pending_cr = false;
                        }
                        if show_ends { out.write_all(b"$")?; }
                        out.write_all(b"\n")?;
                        at_bol = true;
                        p += 1;
                        continue;
                    }
                    if pending_cr {
                        out.write_all(b"\r")?;
                        pending_cr = false;
                    }
                    if at_bol {
                        prev_blank = false;
                        if number || nonblank {
                            write!(out, "{:6}\t", line_no)?;
                            line_no += 1;
                        }
                        at_bol = false;
                    }
                    let start = p;
                    while p < chunk.len() {
                        let c = chunk[p];
                        if c == b'\n'
                            || (cr_to_caret && c == b'\r')
                            || (show_tabs && c == b'\t')
                            || (show_nonprint && c != b'\t' && !(0x20..=0x7e).contains(&c))
                        {
                            break;
                        }
                        p += 1;
                    }
                    if p > start {
                        out.write_all(&chunk[start..p])?;
                        continue;
                    }
                    let mut tmp = [0u8; 4];
                    let tlen = if b == b'\r' && cr_to_caret {
                        pending_cr = true;
                        0
                    } else if b == b'\t' && show_tabs {
                        tmp[0] = b'^'; tmp[1] = b'I'; 2
                    } else if show_nonprint && b != b'\t' {
                        let mut k = 0;
                        let lo = if b >= 128 { tmp[0] = b'M'; tmp[1] = b'-'; k = 2; b - 128 } else { b };
                        if lo < 32 { tmp[k] = b'^'; tmp[k + 1] = lo + 64; k + 2 }
                        else if lo == 127 { tmp[k] = b'^'; tmp[k + 1] = b'?'; k + 2 }
                        else { tmp[k] = lo; k + 1 }
                    } else {
                        tmp[0] = b; 1
                    };
                    if tlen > 0 { out.write_all(&tmp[..tlen])?; }
                    p += 1;
                }
                Ok(())
            })();
            if let Err(e) = r {
                return finish_w(Err(e), st);
            }
        }
    }
    if pending_cr {
        if let Err(e) = out.write_all(b"\r") {
            return finish_w(Err(e), st);
        }
    }
    finish_w(out.flush(), st)
}

// ========================================================================= head / tail

// A directory counts as an opened operand: it gets a header and fails on
// read, unlike a missing file. A zero-length head opens but never reads it.
fn range_input(name: &str, io: &Io, cwd: &Path, cmd: &str, out: &mut dyn Write,
               header: &mut Option<bool>, empty: bool) -> Result<Option<File>, i32> {
    let file = match input_file(name, io, cwd) {
        Ok(f) => Some(f),
        Err(e) if e.kind() == ErrorKind::IsADirectory => None,
        Err(e) => {
            if name == "-" { io.errf(format_args!("{}: -: Bad file descriptor\n", cmd)); }
            else { io.errf(format_args!("{}: cannot open '{}' for reading: {}\n", cmd, name, io_err(&e))); }
            return Err(1);
        }
    };
    if let Some(first) = header {
        let label = if name == "-" { "standard input" } else { name };
        if let Err(e) = writeln!(out, "{}==> {} <==", if *first { "" } else { "\n" }, label) {
            return Err(finish_w(Err(e), 1));
        }
        *first = false;
    }
    if empty { return Ok(None); }
    if file.is_none() {
        io.errf(format_args!("{}: error reading '{}': Is a directory\n", cmd, name));
        return Err(1);
    }
    Ok(file)
}

struct RangeOpts<'a> {
    by_bytes: bool,
    count: u64,
    special_sign: bool, // neg for head ('-'), plus for tail ('+')
    quiet: bool,
    verbose: bool,
    zero: bool,
    files: Vec<&'a str>,
}

fn parse_range_opts<'a>(args: &'a [String], io: &Io, is_tail: bool) -> Option<RangeOpts<'a>> {
    let cmd = if is_tail { "tail" } else { "head" };
    let sign_ch = if is_tail { '+' } else { '-' };
    let other_ch = if is_tail { '-' } else { '+' };
    let mut o = RangeOpts { by_bytes: false, count: 10, special_sign: false, quiet: false, verbose: false, zero: false, files: Vec::new() };
    let mut done = false;
    let mut i = 0;
    let parse_cnt = |s: &str| -> Option<(u64, bool)> {
        if let Some(r) = s.strip_prefix(sign_ch) {
            parse_size_u64_ex(r, true).map(|v| (v, true))
        } else {
            parse_size_u64_ex(s.strip_prefix(other_ch).unwrap_or(s), true).map(|v| (v, false))
        }
    };
    while i < args.len() {
        let a = args[i].as_str();
        if !done && a == "--" { done = true; }
        else if !done && a.starts_with('-') && a != "-" {
            if a == "-q" || a == "--quiet" || a == "--silent" { o.quiet = true; o.verbose = false; }
            else if a == "-v" || a == "--verbose" { o.verbose = true; o.quiet = false; }
            else if a == "-z" || a == "--zero-terminated" { o.zero = true; }
            else if let Some((bb, v)) = if a == "-n" || a == "--lines" {
                i += 1; Some((false, args.get(i).map(|s| s.as_str())))
            } else if let Some(v) = a.strip_prefix("--lines=").or_else(|| a.strip_prefix("-n")) {
                Some((false, Some(v)))
            } else if a == "-c" || a == "--bytes" {
                i += 1; Some((true, args.get(i).map(|s| s.as_str())))
            } else if let Some(v) = a.strip_prefix("--bytes=").or_else(|| a.strip_prefix("-c")) {
                Some((true, Some(v)))
            } else { None } {
                match v.and_then(parse_cnt) {
                    Some((c, sp)) => { o.by_bytes = bb; o.count = c; o.special_sign = sp; }
                    None => {
                        let what = if bb { "bytes" } else { "lines" };
                        io.errf(format_args!("{}: invalid number of {}: '{}'\n", cmd, what, v.unwrap_or("")));
                        return None;
                    }
                }
            } else if let Some((c, bb, qv)) = parse_obsolete_count(&a[1..]) {
                o.by_bytes = bb; o.count = c; o.special_sign = false;
                if let Some(q) = qv { o.quiet = q; o.verbose = !q; }
            } else {
                crate::applets::err_invalid_opt_str(io, cmd, a);
                return None;
            }
        } else {
            o.files.push(a);
        }
        i += 1;
    }
    if o.files.is_empty() { o.files.push("-"); }
    Some(o)
}

#[inline(never)]
pub fn head(args: &[String], io: &Io, cwd: &Path) -> i32 {
    let Some(RangeOpts { by_bytes, count, special_sign: neg, quiet, verbose, zero, files }) = parse_range_opts(args, io, false) else { return 1 };
    let show_hdr = verbose || (!quiet && files.len() > 1);
    let sep = if zero { 0u8 } else { b'\n' };
    let Some(mut out) = out_writer(io) else { return 1 };
    let mut st = 0;
    let mut header = show_hdr.then_some(true);
    for f in files {
        let file = match range_input(f, io, cwd, "head", &mut out, &mut header, !neg && count == 0) {
            Ok(Some(file)) => file,
            Ok(None) => continue,
            Err(SIGPIPE) => return SIGPIPE,
            Err(_) => { st = 1; continue; }
        };
        let r_res = (|| -> Result<std::io::Result<()>, ()> {
            if neg {
                let data = read_contents(&file, f, io, "head")?;
                if by_bytes {
                    let keep = data.len().saturating_sub(count as usize);
                    return Ok(out.write_all(&data[..keep]));
                } else {
                    let mut end = data.len();
                    let mut drop_n = count;
                    if drop_n > 0 && end > 0 && data[end - 1] != sep {
                        // last incomplete line counts as 1
                        end = data[..end].iter().rposition(|&b| b == sep).map_or(0, |p| p + 1);
                        drop_n -= 1;
                    }
                    while drop_n > 0 && end > 0 {
                        // end points right after sep
                        let prev = &data[..end - 1];
                        end = prev.iter().rposition(|&b| b == sep).map_or(0, |p| p + 1);
                        drop_n -= 1;
                    }
                    return Ok(out.write_all(&data[..end]));
                }
            }
            // Positive count: for -c read exact byte count without over-reading pipes;
            // for -n stream with BufReader and seek back if stdin is seekable.
            let fref = &file;
            let mut left = count;
            if by_bytes {
                let mut fr = fref;
                let mut buf = [0u8; 8192];
                let wr = (|| -> std::io::Result<()> {
                    while left > 0 {
                        let want = (buf.len() as u64).min(left) as usize;
                        match fr.read(&mut buf[..want]) {
                            Ok(0) => break,
                            Ok(n) => {
                                out.write_all(&buf[..n])?;
                                left -= n as u64;
                            }
                            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                            Err(e) => return Err(e),
                        }
                    }
                    Ok(())
                })();
                return Ok(wr);
            }
            let mut rd = BufReader::with_capacity(64 * 1024, fref);
            let wr = (|| -> std::io::Result<()> {
                while left > 0 {
                    let buf = rd.fill_buf()?;
                    if buf.is_empty() { break; }
                    let mut take = buf.len();
                    for (pos, &b) in buf.iter().enumerate() {
                        if b == sep {
                            left -= 1;
                            if left == 0 { take = pos + 1; break; }
                        }
                    }
                    out.write_all(&buf[..take])?;
                    rd.consume(take);
                }
                Ok(())
            })();
            if f == "-" {
                let unread = rd.buffer().len() as i64;
                if unread > 0 {
                    let mut fr = fref;
                    let _ = fr.seek(SeekFrom::Current(-unread));
                }
            }
            Ok(wr)
        })();
        match r_res {
            Err(()) => st = 1,
            Ok(Err(e)) => return finish_w(Err(e), st),
            Ok(Ok(())) => {}
        }
    }
    finish_w(out.flush(), st)
}

#[inline(never)]
pub fn tail(args: &[String], io: &Io, cwd: &Path) -> i32 {
    let Some(RangeOpts { by_bytes, count, special_sign: plus, quiet, verbose, zero, files }) = parse_range_opts(args, io, true) else { return 1 };
    // Do not consume shared stdin or even open named operands for tail -0.
    if count == 0 && !plus { return 0; }
    let show_hdr = verbose || (!quiet && files.len() > 1);
    let sep = if zero { 0u8 } else { b'\n' };
    let Some(mut out) = out_writer(io) else { return 1 };
    let mut st = 0;
    let mut header = show_hdr.then_some(true);
    for f in files {
        let file = match range_input(f, io, cwd, "tail", &mut out, &mut header, false) {
            Ok(Some(file)) => file,
            Ok(None) => continue,
            Err(SIGPIPE) => return SIGPIPE,
            Err(_) => { st = 1; continue; }
        };
        let data = match read_contents(&file, f, io, "tail") { Ok(d) => d, Err(()) => { st = 1; continue; } };
        let start = if by_bytes {
            if plus { (count.saturating_sub(1) as usize).min(data.len()) }
            else { data.len().saturating_sub(count as usize) }
        } else if plus {
            let skip = count.saturating_sub(1);
            let mut pos = 0usize;
            let mut k = 0u64;
            while k < skip && pos < data.len() {
                match data[pos..].iter().position(|&b| b == sep) {
                    Some(j) => pos += j + 1,
                    None => pos = data.len(),
                }
                k += 1;
            }
            pos
        } else {
            let mut end = data.len();
            if end > 0 && data[end - 1] == sep { end -= 1; }
            let mut k = 0u64;
            let mut pos = 0usize;
            let mut cur = end;
            loop {
                match data[..cur].iter().rposition(|&b| b == sep) {
                    Some(j) => {
                        k += 1;
                        if k == count { pos = j + 1; break; }
                        cur = j;
                    }
                    None => break,
                }
            }
            pos
        };
        if let Err(e) = out.write_all(&data[start..]) {
            return finish_w(Err(e), st);
        }
    }
    finish_w(out.flush(), st)
}

// ========================================================================= wc

pub fn is_c_locale_val(v: Option<&str>) -> bool {
    matches!(v, Some("C" | "POSIX"))
}

pub fn is_c_locale_env() -> bool {
    for k in ["LC_ALL", "LC_CTYPE", "LANG"] {
        if let Ok(v) = std::env::var(k) {
            if !v.is_empty() {
                return is_c_locale_val(Some(v.as_str()));
            }
        }
    }
    false
}

/// Display column width for `wc -L` (0 for control/combining, 2 for East Asian Wide/Fullwidth/Emoji, 1 otherwise).
fn char_display_width(ch: char) -> u64 {
    let u = ch as u32;
    if u < 0x20 || (0x7f..=0x9f).contains(&u) {
        return 0;
    }
    if matches!(u,
        0x0300..=0x036F | 0x1AB0..=0x1AFF | 0x1DC0..=0x1DFF | 0x200B..=0x200F
        | 0x20D0..=0x20FF | 0xFE00..=0xFE0F | 0xFE20..=0xFE2F
    ) {
        return 0;
    }
    if matches!(u,
        0x1100..=0x115F | 0x2329..=0x232A | 0x2E80..=0x303E | 0x3040..=0xA4CF
        | 0xAC00..=0xD7A3 | 0xF900..=0xFAFF | 0xFE10..=0xFE19 | 0xFE30..=0xFE6F
        | 0xFF00..=0xFF60 | 0xFFE0..=0xFFE6 | 0x1F300..=0x1FAFF | 0x20000..=0x3FFFD
    ) {
        return 2;
    }
    1
}

/// Process a byte slice for `wc -m` (valid UTF-8 chars) and/or `wc -L` (display width).
/// Maintains up to 3 trailing incomplete UTF-8 bytes in `carry` across chunks.
#[cold]
#[inline(never)]
fn wc_utf8_chunk(chunk: &[u8], carry: &mut [u8; 4], carry_len: &mut usize, c_locale: bool, fm: bool, f_l: bool, m: &mut u64, cur_l: &mut u64, max_l: &mut u64, eof: bool) {
    let step_ascii = |b: u8, cur_l: &mut u64, max_l: &mut u64| {
        if matches!(b, b'\n' | b'\r' | 0x0c) {
            if *cur_l > *max_l { *max_l = *cur_l; }
            *cur_l = 0;
        } else if b == b'\t' {
            *cur_l = (*cur_l / 8 + 1) * 8;
        } else if (0x20..0x7f).contains(&b) {
            *cur_l += 1;
        }
    };
    if c_locale {
        if fm { *m += chunk.len() as u64; }
        if f_l {
            for &b in chunk {
                step_ascii(b, cur_l, max_l);
            }
        }
        return;
    }
    let feed_valid = |valid: &str, m: &mut u64, cur_l: &mut u64, max_l: &mut u64| {
        if fm { *m += valid.chars().count() as u64; }
        if f_l {
            for ch in valid.chars() {
                if ch.is_ascii() {
                    step_ascii(ch as u8, cur_l, max_l);
                } else {
                    *cur_l += char_display_width(ch);
                }
            }
        }
    };
    let mut combined: Vec<u8> = Vec::new();
    let data: &[u8] = if *carry_len > 0 {
        combined.reserve(*carry_len + chunk.len());
        combined.extend_from_slice(&carry[..*carry_len]);
        combined.extend_from_slice(chunk);
        *carry_len = 0;
        &combined
    } else {
        chunk
    };
    let mut pos = 0;
    while pos < data.len() {
        match std::str::from_utf8(&data[pos..]) {
            Ok(valid) => {
                feed_valid(valid, m, cur_l, max_l);
                break;
            }
            Err(e) => {
                let good = e.valid_up_to();
                if good > 0 {
                    let valid = unsafe { std::str::from_utf8_unchecked(&data[pos..pos + good]) };
                    feed_valid(valid, m, cur_l, max_l);
                    pos += good;
                }
                match e.error_len() {
                    Some(bad_len) => {
                        // Invalid UTF-8 sequence: ignored by GNU `wc -m` and `wc -L`
                        pos += bad_len;
                    }
                    None => {
                        if eof {
                            break;
                        }
                        let rem = data.len() - pos;
                        carry[..rem].copy_from_slice(&data[pos..]);
                        *carry_len = rem;
                        break;
                    }
                }
            }
        }
    }
}

#[inline(never)]
pub fn wc_with_locale(args: &[String], io: &Io, cwd: &Path, c_locale: bool) -> i32 {
    let (mut fl, mut fw, mut fc, mut fm, mut f_l) = (false, false, false, false, false);
    let mut files = Vec::new();
    let mut done = false;
    for a in args {
        if !done && a == "--" { done = true; }
        else if !done && a.starts_with('-') && a != "-" {
            match a.as_str() {
                "--lines" => fl = true,
                "--words" => fw = true,
                "--bytes" => fc = true,
                "--chars" => fm = true,
                "--max-line-length" => f_l = true,
                s if !s.starts_with("--") => {
                    for c in s[1..].chars() {
                        match c {
                            'l' => fl = true,
                            'w' => fw = true,
                            'c' => fc = true,
                            'm' => fm = true,
                            'L' => f_l = true,
                            _ => { crate::applets::err_invalid_opt(io, "wc", c); return 1; }
                        }
                    }
                }
                _ => { crate::applets::err_unrec_opt(io, "wc", a); return 1; }
            }
        } else {
            files.push(a.as_str());
        }
    }
    if !(fl || fw || fc || fm || f_l) {
        fl = true; fw = true; fc = true;
    }
    let no_args = files.is_empty();
    if no_args { files.push("-"); }
    let num_cols = fl as usize + fw as usize + fc as usize + fm as usize + f_l as usize;

    #[derive(Default)]
    struct Counts<'a> { l: u64, w: u64, c: u64, m: u64, max_l: u64, name: Option<&'a str> }
    let mut rows: Vec<Counts> = Vec::new();
    let mut st = 0;
    let mut tot = Counts { name: Some("total"), ..Counts::default() };
    let single = num_cols == 1 && files.len() == 1;
    let mut nonregular = false;

    let mut stack_buf = [0u8; 4096];
    let mut heap_buf: Vec<u8> = Vec::new();
    let bytes_only = fc && !(fl || fw || fm || f_l);
    for &f in &files {
        let mut rd = match open_reader(f, io, cwd, "wc") {
            Ok(r) => r,
            Err(e) => {
                st = 1;
                // GNU wc prints zero counts for a read error, not for an open failure.
                if e == ErrorKind::IsADirectory {
                    nonregular = true;
                    rows.push(Counts { name: Some(f), ..Counts::default() });
                }
                continue;
            }
        };
        let seekable = crate::builtins::is_seekable_file(&rd);
        if !single && !nonregular { nonregular = !seekable; }
        let (mut l, mut w, mut c, mut m, mut max_l, mut cur_l) = (0u64, 0u64, 0u64, 0u64, 0u64, 0u64);
        if bytes_only && f != "-" && seekable {
            if let Ok(meta) = rd.metadata() {
                if meta.is_file() {
                    c = meta.len();
                    tot.c += c;
                    rows.push(Counts { c, name: (!no_args).then_some(f), ..Counts::default() });
                    continue;
                }
            }
        }
        let mut in_word = false;
        let mut utf8_carry = [0u8; 4];
        let mut utf8_carry_len = 0usize;
        let need_utf8 = f_l || (fm && !c_locale);
        loop {
            let slice: &mut [u8] = if heap_buf.is_empty() { &mut stack_buf } else { &mut heap_buf };
            let n = match rd.read(slice) {
                Ok(0) => break,
                Ok(n) => n,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) => { crate::applets::err_io(io, "wc", f, &e); st = 1; break; }
            };
            let chunk = &slice[..n];
            c += n as u64;
            if fl {
                l += memchr::memchr_iter(b'\n', chunk).count() as u64;
            }
            if need_utf8 {
                wc_utf8_chunk(chunk, &mut utf8_carry, &mut utf8_carry_len, c_locale, fm, f_l, &mut m, &mut cur_l, &mut max_l, false);
            } else if fm {
                m += n as u64;
            }
            if fw {
                for &b in chunk {
                    let ws = matches!(b, b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c);
                    if ws { in_word = false; }
                    else if !in_word && (b >= 0x21 || b >= 0x80) { in_word = true; w += 1; }
                }
            }
            if heap_buf.is_empty() && n == stack_buf.len() {
                heap_buf.resize(256 * 1024, 0);
            }
        }
        if need_utf8 && utf8_carry_len > 0 {
            wc_utf8_chunk(&[], &mut utf8_carry, &mut utf8_carry_len, c_locale, fm, f_l, &mut m, &mut cur_l, &mut max_l, true);
        }
        if cur_l > max_l { max_l = cur_l; }
        tot.l += l; tot.w += w; tot.c += c; tot.m += m; tot.max_l = tot.max_l.max(max_l);
        rows.push(Counts { l, w, c, m, max_l, name: (!no_args).then_some(f) });
    }
    let tot_c = tot.c;
    // R12: print `total` whenever >= 2 file arguments were specified (even if one failed to open)
    if files.len() > 1 {
        rows.push(tot);
    }
    // A stream or directory sets a minimum width of seven, except for a
    // single count on one input. A single-column pipeline needs no stat.
    let width = if single {
        1usize
    } else {
        let mut max_v = tot_c;
        for r in &rows {
            if fl { max_v = max_v.max(r.l); }
            if fw { max_v = max_v.max(r.w); }
            if fc { max_v = max_v.max(r.c); }
            if fm { max_v = max_v.max(r.m); }
            if f_l { max_v = max_v.max(r.max_l); }
        }
        let mut w = 1usize;
        let mut x = max_v;
        while x >= 10 { x /= 10; w += 1; }
        w.max(if nonregular { 7 } else { 1 })
    };
    let mut out = String::new();
    for r in &rows {
        use std::fmt::Write as _;
        let mut sep = "";
        for (en, val) in [(fl, r.l), (fw, r.w), (fm, r.m), (fc, r.c), (f_l, r.max_l)] {
            if en {
                let _ = write!(out, "{}{:>w$}", sep, val, w = width);
                sep = " ";
            }
        }
        if let Some(ref n) = r.name {
            out.push(' ');
            out.push_str(n);
        }
        out.push('\n');
    }
    if !io.out(&out) { return SIGPIPE; }
    st
}

// ========================================================================= sort

#[derive(Clone, Default)]
struct SortFlags {
    reverse: bool,
    numeric: bool,
    general_num: bool,
    human_num: bool,
    month: bool,
    random: bool,
    version: bool,
    ignore_case: bool,
    ignore_blanks: bool,
    dict_order: bool,
    ignore_nonprinting: bool,
}

#[derive(Clone)]
struct KeySpec {
    start_field: usize, // 1-based
    start_char: usize,  // 1-based (0 = unset)
    end_field: Option<usize>,
    end_char: usize,
    flags: SortFlags,
    has_own_flags: bool,
}

fn parse_key_part(s: &str) -> Option<(usize, usize, SortFlags, bool)> {
    let mut fl = SortFlags::default();
    let mut has_f = false;
    let bytes = s.as_bytes();
    let mut i = 0;
    let mut f = 0usize;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        f = f * 10 + (bytes[i] - b'0') as usize;
        i += 1;
    }
    if f == 0 { return None; }
    let mut c = 0usize;
    if i < bytes.len() && bytes[i] == b'.' {
        i += 1;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            c = c * 10 + (bytes[i] - b'0') as usize;
            i += 1;
        }
    }
    while i < bytes.len() {
        has_f = true;
        match bytes[i] {
            b'r' => fl.reverse = true,
            b'n' => fl.numeric = true,
            b'g' => fl.general_num = true,
            b'h' => fl.human_num = true,
            b'M' => fl.month = true,
            b'R' => fl.random = true,
            b'V' => fl.version = true,
            b'f' => fl.ignore_case = true,
            b'b' => fl.ignore_blanks = true,
            b'd' => fl.dict_order = true,
            b'i' => fl.ignore_nonprinting = true,
            _ => return None,
        }
        i += 1;
    }
    Some((f, c, fl, has_f))
}

fn parse_key(s: &str) -> Option<KeySpec> {
    let (a, b) = match s.split_once(',') {
        Some((x, y)) => (x, Some(y)),
        None => (s, None),
    };
    let (sf, sc, mut fl, mut has_f) = parse_key_part(a)?;
    let (ef, ec) = if let Some(bp) = b {
        let (ef, ec, fl2, hf2) = parse_key_part(bp)?;
        if hf2 {
            has_f = true;
            fl.reverse |= fl2.reverse;
            fl.numeric |= fl2.numeric;
            fl.general_num |= fl2.general_num;
            fl.human_num |= fl2.human_num;
            fl.month |= fl2.month;
            fl.random |= fl2.random;
            fl.version |= fl2.version;
            fl.ignore_case |= fl2.ignore_case;
            fl.dict_order |= fl2.dict_order;
            fl.ignore_nonprinting |= fl2.ignore_nonprinting;
        }
        (Some(ef), ec)
    } else {
        (None, 0)
    };
    Some(KeySpec { start_field: sf, start_char: sc, end_field: ef, end_char: ec, flags: fl, has_own_flags: has_f })
}

/// Zero-allocation field-range extractor for `sort -k`.
#[inline]
fn extract_key<'a>(line: &'a [u8], ks: &KeySpec, delim: Option<u8>, ignore_blanks: bool) -> &'a [u8] {
    let sidx = ks.start_field.saturating_sub(1);
    let eidx = ks.end_field.map(|ef| ef.saturating_sub(1));
    let mut start_span: Option<(usize, usize)> = None;
    let mut end_span: Option<(usize, usize)> = None;
    let stop_at = eidx.map_or(sidx, |e| e.max(sidx));

    if let Some(d) = delim {
        let mut field_no = 0usize;
        let mut st = 0usize;
        for (i, &b) in line.iter().enumerate() {
            if b == d {
                if field_no == sidx { start_span = Some((st, i)); }
                if eidx == Some(field_no) { end_span = Some((st, i)); }
                if field_no >= stop_at { break; }
                field_no += 1;
                st = i + 1;
            }
        }
        if start_span.is_none() && field_no == sidx {
            start_span = Some((st, line.len()));
        }
        if eidx == Some(field_no) && end_span.is_none() {
            end_span = Some((st, line.len()));
        }
    } else {
        let mut field_no = 0usize;
        let mut i = 0usize;
        while i < line.len() {
            let st = i;
            while i < line.len() && (line[i] == b' ' || line[i] == b'\t') { i += 1; }
            if i == line.len() { break; }
            while i < line.len() && line[i] != b' ' && line[i] != b'\t' { i += 1; }
            if field_no == sidx { start_span = Some((st, i)); }
            if eidx == Some(field_no) { end_span = Some((st, i)); }
            if field_no >= stop_at { break; }
            field_no += 1;
        }
    }

    let Some((mut start, _)) = start_span else {
        return b"";
    };
    if ignore_blanks || delim.is_none() {
        while start < line.len() && (line[start] == b' ' || line[start] == b'\t') {
            start += 1;
        }
    }
    if ks.start_char > 1 {
        start = (start + ks.start_char - 1).min(line.len());
    }
    let end = match eidx {
        None => line.len(),
        Some(_) => match end_span {
            None => line.len(),
            Some((mut e0, e1)) => {
                if ks.end_char > 0 {
                    if delim.is_none() {
                        while e0 < line.len() && (line[e0] == b' ' || line[e0] == b'\t') { e0 += 1; }
                    }
                    (e0 + ks.end_char).min(e1)
                } else {
                    e1
                }
            }
        },
    };
    if start >= end { b"" } else { &line[start..end] }
}

fn leading_num(b: &[u8]) -> (f64, usize) {
    let mut i = 0;
    while i < b.len() && (b[i] == b' ' || b[i] == b'\t') { i += 1; }
    let start = i;
    if i < b.len() && b[i] == b'-' { i += 1; }
    let mut dot = false;
    while i < b.len() {
        if b[i].is_ascii_digit() { i += 1; }
        else if b[i] == b'.' && !dot { dot = true; i += 1; }
        else { break; }
    }
    let n = std::str::from_utf8(&b[start..i]).ok().and_then(|s| s.parse::<f64>().ok()).unwrap_or(0.0);
    (n, i)
}

#[inline]
fn parse_general_num(b: &[u8]) -> f64 {
    let s = std::str::from_utf8(b).unwrap_or("").trim_start();
    let tok = s.split_whitespace().next().unwrap_or("");
    let (neg, rest) = if let Some(r) = tok.strip_prefix('-') {
        (true, r)
    } else if let Some(r) = tok.strip_prefix('+') {
        (false, r)
    } else {
        (false, tok)
    };
    if let Some(hex) = rest.strip_prefix("0x").or_else(|| rest.strip_prefix("0X")) {
        let digits: String = hex.chars().take_while(|c| c.is_ascii_hexdigit()).collect();
        if !digits.is_empty() {
            if let Ok(v) = u128::from_str_radix(&digits, 16) {
                let f = v as f64;
                return if neg { -f } else { f };
            }
        }
    }
    if let Ok(v) = tok.parse::<f64>() {
        return v;
    }
    let bytes = tok.as_bytes();
    let mut i = 0;
    if i < bytes.len() && (bytes[i] == b'+' || bytes[i] == b'-') {
        i += 1;
    }
    let mut has_dig = false;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        has_dig = true;
        i += 1;
    }
    if i < bytes.len() && bytes[i] == b'.' {
        i += 1;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            has_dig = true;
            i += 1;
        }
    }
    if has_dig && i < bytes.len() && (bytes[i] == b'e' || bytes[i] == b'E') {
        let save = i;
        i += 1;
        if i < bytes.len() && (bytes[i] == b'+' || bytes[i] == b'-') {
            i += 1;
        }
        let exp_start = i;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
        }
        if i == exp_start {
            i = save;
        }
    }
    if has_dig {
        tok[..i].parse::<f64>().unwrap_or(0.0)
    } else {
        0.0
    }
}

#[inline]
fn parse_human_num(b: &[u8]) -> f64 {
    let (v, i) = leading_num(b);
    let mult = match b.get(i).copied() {
        Some(b'K' | b'k') => 1024.0,
        Some(b'M') => 1024.0 * 1024.0,
        Some(b'G') => 1024.0 * 1024.0 * 1024.0,
        Some(b'T') => 1024.0_f64.powi(4),
        Some(b'P') => 1024.0_f64.powi(5),
        _ => 1.0,
    };
    v * mult
}

/// GNU `sort -M`: unknown = 0 (before JAN), JAN..DEC = 1..12 (case-insensitive, leading blanks ignored).
#[inline]
fn parse_month(mut b: &[u8]) -> u8 {
    while b.first().is_some_and(|c| *c == b' ' || *c == b'\t') { b = &b[1..]; }
    if b.len() < 3 { return 0; }
    let tri = [b[0].to_ascii_uppercase(), b[1].to_ascii_uppercase(), b[2].to_ascii_uppercase()];
    match &tri {
        b"JAN" => 1, b"FEB" => 2, b"MAR" => 3, b"APR" => 4,
        b"MAY" => 5, b"JUN" => 6, b"JUL" => 7, b"AUG" => 8,
        b"SEP" => 9, b"OCT" => 10, b"NOV" => 11, b"DEC" => 12,
        _ => 0,
    }
}

/// Deterministic-per-invocation hash for GNU `sort -R` (identical keys group together).
#[inline]
fn hash_random_key(b: &[u8], seed: u64) -> u64 {
    let mut h = seed ^ 0xcbf29ce484222325u64;
    for &x in b {
        h ^= x as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h ^= h >> 30;
    h = h.wrapping_mul(0xbf58476d1ce4e5b9);
    h ^= h >> 27;
    h = h.wrapping_mul(0x94d049bb133111eb);
    h ^ (h >> 31)
}

// File-version order: compare the stem before archive suffixes (.tar.gz),
// then the whole key. Compute the suffix boundary once, not on each comparison.
fn version_stem(s: &[u8]) -> usize {
    // A leading dot belongs to the name. A later dot tentatively starts
    // a suffix: a digit or a second dot immediately after it cancels it.
    let mut end = s.len();
    let mut after_dot = false;
    for (i, &c) in s.iter().enumerate().skip(1) {
        if c == b'.' && !after_dot {
            end = end.min(i);
            after_dot = true;
        } else {
            if !(c.is_ascii_alphabetic() || c == b'~' || (!after_dot && c.is_ascii_digit())) {
                end = s.len();
            }
            after_dot = false;
        }
    }
    end
}

// Cache the first digit run in the stem. Only use unequal values after an
// exact prefix match; saturation and unusually long prefixes fall back to
// the lossless comparator. Keep the offset small so PreKey stays compact.
fn version_number(s: &[u8]) -> (u16, u32) {
    let Some(i) = s.iter().position(u8::is_ascii_digit) else { return (0, 0) };
    let Ok(offset) = u16::try_from(i) else { return (0, 0) };
    let mut n = 0u32;
    for &b in &s[i..] {
        if !b.is_ascii_digit() { break; }
        n = n.saturating_mul(10).saturating_add(u32::from(b - b'0'));
    }
    (offset, n)
}

fn cmp_version(mut a: &[u8], mut b: &[u8]) -> Ordering {
    fn rank(c: Option<&u8>) -> i16 {
        match c.copied() {
            Some(b'~') => -1,
            None | Some(b'0'..=b'9') => 0,
            Some(c) if c.is_ascii_alphabetic() => c as i16,
            Some(c) => 256 + c as i16,
        }
    }
    while !a.is_empty() || !b.is_empty() {
        while a.first().is_some_and(|c| !c.is_ascii_digit()) || b.first().is_some_and(|c| !c.is_ascii_digit()) {
            let ord = rank(a.first()).cmp(&rank(b.first()));
            if ord != Ordering::Equal { return ord; }
            a = &a[1..];
            b = &b[1..];
        }
        // Compare arbitrarily long digit runs without parsing or allocating.
        while a.first() == Some(&b'0') { a = &a[1..]; }
        while b.first() == Some(&b'0') { b = &b[1..]; }
        let mut diff = Ordering::Equal;
        while a.first().is_some_and(u8::is_ascii_digit) && b.first().is_some_and(u8::is_ascii_digit) {
            if diff == Ordering::Equal { diff = a[0].cmp(&b[0]); }
            a = &a[1..];
            b = &b[1..];
        }
        if a.first().is_some_and(u8::is_ascii_digit) { return Ordering::Greater; }
        if b.first().is_some_and(u8::is_ascii_digit) { return Ordering::Less; }
        if diff != Ordering::Equal { return diff; }
    }
    Ordering::Equal
}

fn version_order(a: &[u8], ai: usize, b: &[u8], bi: usize) -> Ordering {
    fn group(s: &[u8]) -> u8 {
        match s { b"" => 0, b"." => 1, b".." => 2, [b'.', ..] => 3, _ => 4 }
    }
    let ord = group(a).cmp(&group(b));
    if ord != Ordering::Equal { return ord; }
    let (x, y) = (&a[..ai], &b[..bi]);
    let ord = if (ai != a.len() || bi != b.len()) && x == y { cmp_version(a, b) } else { cmp_version(x, y) };
    // Git for Windows coreutils 8.32 retains different zero spellings even with -u.
    ord.then_with(|| a.cmp(b))
}

pub fn cmp_file_version(a: &[u8], b: &[u8]) -> Ordering {
    version_order(a, version_stem(a), b, version_stem(b))
}

/// Pre-computed Schwartzian sort key (computed once per line instead of O(N log N) times).
enum PreKey<'a> {
    Raw(&'a [u8]),
    Num(f64),
    Month(u8),
    Rand(u64, &'a [u8]),
    Version(&'a [u8], usize, u16, u32),
    Folded(Vec<u8>),
}

impl<'a> PreKey<'a> {
    #[inline]
    fn build(mut slice: &'a [u8], fl: &SortFlags, rand_seed: u64) -> Self {
        if fl.ignore_blanks {
            while slice.first().is_some_and(|c| *c == b' ' || *c == b'\t') { slice = &slice[1..]; }
        }
        if fl.numeric {
            PreKey::Num(leading_num(slice).0)
        } else if fl.general_num {
            PreKey::Num(parse_general_num(slice))
        } else if fl.human_num {
            PreKey::Num(parse_human_num(slice))
        } else if fl.month {
            PreKey::Month(parse_month(slice))
        } else if fl.random {
            PreKey::Rand(hash_random_key(slice, rand_seed), slice)
        } else if fl.version {
            let end = version_stem(slice);
            let (prefix, number) = version_number(&slice[..end]);
            PreKey::Version(slice, end, prefix, number)
        } else if fl.ignore_case || fl.dict_order || fl.ignore_nonprinting {
            let v: Vec<u8> = slice.iter().copied()
                .filter(|c| (!fl.dict_order || c.is_ascii_alphanumeric() || *c == b' ' || *c == b'\t')
                    && (!fl.ignore_nonprinting || (*c >= 0x20 && *c <= 0x7e)))
                .map(|c| if fl.ignore_case { c.to_ascii_uppercase() } else { c })
                .collect();
            PreKey::Folded(v)
        } else {
            PreKey::Raw(slice)
        }
    }

    #[inline]
    fn cmp_with(&self, other: &Self, reverse: bool) -> Ordering {
        let ord = match (self, other) {
            (PreKey::Raw(a), PreKey::Raw(b)) => a.cmp(b),
            (PreKey::Num(a), PreKey::Num(b)) => a.partial_cmp(b).unwrap_or(Ordering::Equal),
            (PreKey::Month(a), PreKey::Month(b)) => a.cmp(b),
            (PreKey::Rand(ha, a), PreKey::Rand(hb, b)) => ha.cmp(hb).then_with(|| a.cmp(b)),
            (PreKey::Version(a, ai, ap, an), PreKey::Version(b, bi, bp, bn)) => {
                if an != bn && *an != 0 && *bn != 0 && ap == bp
                    && (*ap == 0 || a[..*ap as usize] == b[..*bp as usize]) {
                    an.cmp(bn)
                } else { version_order(a, *ai, b, *bi) }
            }
            (PreKey::Folded(a), PreKey::Folded(b)) => a.cmp(b),
            _ => Ordering::Equal,
        };
        if reverse { ord.reverse() } else { ord }
    }
}

#[derive(Clone, Copy)]
struct PlainRec {
    prefix: u64,
    off: u32,
    len: u32,
}

#[inline]
fn make_plain_rec(data: &[u8], off: usize, len: usize) -> PlainRec {
    let s = &data[off..off + len];
    let prefix = if len >= 8 {
        u64::from_be_bytes(s[..8].try_into().unwrap())
    } else {
        let mut b = [0u8; 8];
        b[..len].copy_from_slice(s);
        u64::from_be_bytes(b)
    };
    PlainRec { prefix, off: off as u32, len: len as u32 }
}

#[inline(always)]
fn cmp_plain(data: &[u8], a: PlainRec, b: PlainRec, rev: bool) -> Ordering {
    let ord = a.prefix.cmp(&b.prefix).then_with(|| {
        if a.len <= 8 || b.len <= 8 {
            a.len.cmp(&b.len)
        } else {
            let sa = &data[a.off as usize + 8..a.off as usize + a.len as usize];
            let sb = &data[b.off as usize + 8..b.off as usize + b.len as usize];
            sa.cmp(sb)
        }
    });
    if rev { ord.reverse() } else { ord }
}

fn merge_plain_into(data: &[u8], a: &[PlainRec], b: &[PlainRec], dst: &mut [PlainRec], rev: bool) {
    let (mut i, mut j, mut k) = (0usize, 0usize, 0usize);
    while i < a.len() && j < b.len() {
        if cmp_plain(data, a[i], b[j], rev) != Ordering::Greater {
            dst[k] = a[i];
            i += 1;
        } else {
            dst[k] = b[j];
            j += 1;
        }
        k += 1;
    }
    let ra = a.len() - i;
    if ra > 0 { dst[k..k + ra].copy_from_slice(&a[i..]); k += ra; }
    let rb = b.len() - j;
    if rb > 0 { dst[k..k + rb].copy_from_slice(&b[j..]); }
}

fn par_sort_plain(data: &[u8], src: &mut [PlainRec], tmp: &mut [PlainRec], depth: u8, rev: bool) {
    if depth == 0 || src.len() < 32_768 {
        src.sort_unstable_by(|&a, &b| cmp_plain(data, a, b, rev));
        return;
    }
    let mid = src.len() / 2;
    let (sa, sb) = src.split_at_mut(mid);
    let (ta, tb) = tmp.split_at_mut(mid);
    std::thread::scope(|s| {
        let h = s.spawn(|| par_sort_plain(data, sb, tb, depth - 1, rev));
        par_sort_plain(data, sa, ta, depth - 1, rev);
        let _ = h.join();
    });
    merge_plain_into(data, sa, sb, tmp, rev);
    src.copy_from_slice(tmp);
}

fn topk_push(data: &[u8], heap: &mut Vec<PlainRec>, k: usize, rec: PlainRec, rev: bool) {
    if heap.len() < k {
        let mut i = heap.len();
        heap.push(rec);
        while i > 0 {
            let p = (i - 1) >> 1;
            if cmp_plain(data, heap[i], heap[p], rev) == Ordering::Greater {
                heap.swap(i, p);
                i = p;
            } else {
                break;
            }
        }
        return;
    }
    if (!rev && rec.prefix > heap[0].prefix) || (rev && rec.prefix < heap[0].prefix) {
        return;
    }
    if cmp_plain(data, rec, heap[0], rev) != Ordering::Less {
        return;
    }
    heap[0] = rec;
    let mut i = 0usize;
    loop {
        let l = (i << 1) + 1;
        if l >= k { break; }
        let r = l + 1;
        let big = if r < k && cmp_plain(data, heap[r], heap[l], rev) == Ordering::Greater { r } else { l };
        if cmp_plain(data, heap[big], heap[i], rev) == Ordering::Greater {
            heap.swap(i, big);
            i = big;
        } else {
            break;
        }
    }
}

fn sort_plain_records(data: &[u8], recs: &mut Vec<PlainRec>, rev: bool, limit: Option<usize>, unique: bool) {
    let avail = std::thread::available_parallelism().map_or(1, |n| n.get());
    let depth = if recs.len() >= 262_144 && avail >= 8 {
        3
    } else if recs.len() >= 65_536 && avail >= 4 {
        2
    } else if recs.len() >= 32_768 && avail >= 2 {
        1
    } else {
        0
    };
    if depth == 0 {
        par_sort_plain(data, recs, &mut [], 0, rev);
    } else {
        let mut tmp = vec![PlainRec { prefix: 0, off: 0, len: 0 }; recs.len()];
        par_sort_plain(data, recs, &mut tmp, depth, rev);
    }
    if unique {
        recs.dedup_by(|a, b| cmp_plain(data, *a, *b, rev) == Ordering::Equal);
    }
    if let Some(k) = limit {
        recs.truncate(k);
    }
}

fn write_sort_out(out_file: Option<String>, io: &Io, cwd: &Path, f: &mut dyn FnMut(&mut dyn Write) -> std::io::Result<()>) -> i32 {
    if let Some(of) = out_file {
        let p = path::resolve(cwd, &of);
        match crate::umask::open_create(&p, OpenOptions::new().write(true).create(true).truncate(true)) {
            Ok(fh) => {
                let mut bw = BufWriter::with_capacity(256 * 1024, &fh);
                if let Err(e) = f(&mut bw) {
                    crate::applets::err_io(io, "sort", &of, &e);
                    return 2;
                }
                0
            }
            Err(e) => {
                io.errf(format_args!("sort: open failed: {}: {}\n", of, io_err(&e)));
                2
            }
        }
    } else {
        let out_fd = match io.fds[1].as_deref() { Some(fh) => fh, None => return 1 };
        let mut bw = BufWriter::with_capacity(256 * 1024, out_fd);
        finish_w(f(&mut bw), 0)
    }
}

#[inline(never)]
pub fn sort(args: &[String], io: &Io, cwd: &Path) -> i32 {
    sort_limit(args, None, io, cwd)
}

pub fn sort_limit(args: &[String], limit: Option<usize>, io: &Io, cwd: &Path) -> i32 {
    let mut gflags = SortFlags::default();
    let mut keys: Vec<KeySpec> = Vec::new();
    let mut delim: Option<u8> = None;
    let mut unique = false;
    let mut stable = false;
    let mut check = false;
    let mut check_quiet = false;
    let mut merge = false;
    let mut zero = false;
    let mut out_file: Option<String> = None;
    let mut files = Vec::new();
    let mut done = false;
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        if !done && a == "--" { done = true; }
        else if !done && a.starts_with('-') && a != "-" {
            if a == "--reverse" { gflags.reverse = true; }
            else if a == "--numeric-sort" { gflags.numeric = true; }
            else if a == "--general-numeric-sort" { gflags.general_num = true; }
            else if a == "--human-numeric-sort" { gflags.human_num = true; }
            else if a == "--month-sort" { gflags.month = true; }
            else if a == "--random-sort" { gflags.random = true; }
            else if a == "--version-sort" { gflags.version = true; }
            else if a == "--ignore-case" { gflags.ignore_case = true; }
            else if a == "--ignore-leading-blanks" { gflags.ignore_blanks = true; }
            else if a == "--dictionary-order" { gflags.dict_order = true; }
            else if a == "--ignore-nonprinting" { gflags.ignore_nonprinting = true; }
            else if a == "--unique" { unique = true; }
            else if a == "--stable" { stable = true; }
            else if a == "--check" { check = true; }
            else if a == "--zero-terminated" { zero = true; }
            else if a == "--merge" { merge = true; }
            else if a == "--output" { i += 1; out_file = args.get(i).cloned(); }
            else if let Some(v) = a.strip_prefix("--output=") { out_file = Some(v.to_string()); }
            else if a == "--key" {
                i += 1;
                if let Some(k) = args.get(i).and_then(|v| parse_key(v)) { keys.push(k); }
                else { io.err("sort: invalid key\n"); return 2; }
            } else if let Some(v) = a.strip_prefix("--key=") {
                if let Some(k) = parse_key(v) { keys.push(k); }
                else { io.errf(format_args!("sort: invalid key '{}'\n", v)); return 2; }
            } else if a == "--field-separator" {
                i += 1;
                delim = args.get(i).and_then(|v| v.as_bytes().first().copied());
            } else if let Some(v) = a.strip_prefix("--field-separator=") {
                delim = v.as_bytes().first().copied();
            } else if a.starts_with("--buffer-size") || a.starts_with("--parallel") || a.starts_with("--temporary-directory") {
                if !a.contains('=') { i += 1; }
            } else if !a.starts_with("--") {
                let bs = a.as_bytes();
                let mut k = 1;
                while k < bs.len() {
                    match bs[k] {
                        b'r' => gflags.reverse = true,
                        b'n' => gflags.numeric = true,
                        b'g' => gflags.general_num = true,
                        b'h' => gflags.human_num = true,
                        b'M' => gflags.month = true,
                        b'R' => gflags.random = true,
                        b'V' => gflags.version = true,
                        b'f' => gflags.ignore_case = true,
                        b'b' => gflags.ignore_blanks = true,
                        b'd' => gflags.dict_order = true,
                        b'u' => unique = true,
                        b's' => stable = true,
                        b'c' => check = true,
                        b'C' => { check = true; check_quiet = true; }
                        b'z' => zero = true,
                        b'm' => merge = true,
                        b'i' => gflags.ignore_nonprinting = true,
                        b'k' => {
                            let v = if k + 1 < bs.len() { &a[k + 1..] } else { i += 1; args.get(i).map(|s| s.as_str()).unwrap_or("") };
                            match parse_key(v) {
                                Some(ks) => keys.push(ks),
                                None => { io.errf(format_args!("sort: invalid key '{}'\n", v)); return 2; }
                            }
                            break;
                        }
                        b't' => {
                            let v = if k + 1 < bs.len() { &a[k + 1..] } else { i += 1; args.get(i).map(|s| s.as_str()).unwrap_or("") };
                            delim = v.as_bytes().first().copied();
                            break;
                        }
                        b'o' => {
                            let v = if k + 1 < bs.len() { a[k + 1..].to_string() } else { i += 1; args.get(i).cloned().unwrap_or_default() };
                            out_file = Some(v);
                            break;
                        }
                        b'S' | b'T' => {
                            if k + 1 == bs.len() { i += 1; }
                            break;
                        }
                        c => { crate::applets::err_invalid_opt(io, "sort", c as char); return 2; }
                    }
                    k += 1;
                }
            } else {
                crate::applets::err_unrec_opt(io, "sort", a);
                return 2;
            }
        } else {
            files.push(a.to_string());
        }
        i += 1;
    }
    if files.is_empty() { files.push("-".into()); }
    let sep = if zero { 0u8 } else { b'\n' };

    let mut bufs: Vec<Vec<u8>> = Vec::with_capacity(files.len());
    for f in &files {
        match read_all_input(f, io, cwd, "sort") {
            Ok(b) => bufs.push(b),
            Err(()) => return 2,
        }
    }
    let plain_bytes = keys.is_empty()
        && !gflags.numeric && !gflags.general_num && !gflags.human_num
        && !gflags.month && !gflags.random && !gflags.version
        && !gflags.ignore_case && !gflags.dict_order && !gflags.ignore_blanks
        && !gflags.ignore_nonprinting;
    let eff_limit = if out_file.is_some() || check || zero { None } else { limit };

    // Plain-bytes fast path: pack 8-byte prefix + (off, len) into 16 bytes directly from
    // memchr, with streaming top-K heap (for `sort | head`) and parallel sort/merge.
    if plain_bytes && !merge && !check {
        let total: usize = bufs.iter().map(|b| b.len() + 1).sum();
        if total <= u32::MAX as usize {
            if bufs.len() > 1 {
                let mut combined = Vec::with_capacity(total);
                for b in &bufs {
                    if !b.is_empty() {
                        combined.extend_from_slice(b);
                        if b.last() != Some(&sep) {
                            combined.push(sep);
                        }
                    }
                }
                bufs.clear();
                bufs.push(combined);
            }
            let data = &bufs[0];
            let top_k = eff_limit.filter(|&k| !unique && k <= 128);
            let recs = if data.is_empty() || top_k == Some(0) {
                Vec::new()
            } else {
                let cap = top_k.unwrap_or_else(|| (data.len() / 32).clamp(16, 1 << 20));
                let mut v = Vec::with_capacity(cap);
                let mut start = 0usize;
                for pos in memchr::memchr_iter(sep, data) {
                    let r = make_plain_rec(data, start, pos - start);
                    if let Some(k) = top_k { topk_push(data, &mut v, k, r, gflags.reverse); } else { v.push(r); }
                    start = pos + 1;
                }
                if start < data.len() {
                    let r = make_plain_rec(data, start, data.len() - start);
                    if let Some(k) = top_k { topk_push(data, &mut v, k, r, gflags.reverse); } else { v.push(r); }
                }
                if top_k.is_some() {
                    par_sort_plain(data, &mut v, &mut [], 0, gflags.reverse);
                } else {
                    sort_plain_records(data, &mut v, gflags.reverse, eff_limit, unique);
                }
                v
            };
            return write_sort_out(out_file, io, cwd, &mut |w| {
                for r in &recs {
                    let off = r.off as usize;
                    let end = off + r.len as usize;
                    if end < data.len() && data[end] == sep {
                        w.write_all(&data[off..=end])?;
                    } else {
                        w.write_all(&data[off..end])?;
                        w.write_all(&[sep])?;
                    }
                }
                w.flush()
            });
        }
    }

    // Merge builds its own runs. Avoid splitting every file twice.
    let mut lines = Vec::new();
    if !merge || check {
        for b in &bufs {
            if lines.is_empty() { lines = split_records(b, sep); }
            else { lines.extend(split_records(b, sep)); }
        }
    }
    stable |= unique;

    let rand_seed = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos() as u64
        ^ ((std::process::id() as u64) << 32)
        ^ (&lines as *const Vec<&[u8]> as u64);

    let last_rev = gflags.reverse;
    let cmp_keys = |a: &[u8], b: &[u8]| -> Ordering {
        if keys.is_empty() {
            PreKey::build(a, &gflags, rand_seed).cmp_with(&PreKey::build(b, &gflags, rand_seed), gflags.reverse)
        } else {
            for ks in &keys {
                let fl = if ks.has_own_flags { &ks.flags } else { &gflags };
                let ka = extract_key(a, ks, delim, fl.ignore_blanks);
                let kb = extract_key(b, ks, delim, fl.ignore_blanks);
                let ord = PreKey::build(ka, fl, rand_seed).cmp_with(&PreKey::build(kb, fl, rand_seed), fl.reverse);
                if ord != Ordering::Equal { return ord; }
            }
            Ordering::Equal
        }
    };
    let cmp_full = |a: &[u8], b: &[u8]| -> Ordering {
        let ord = cmp_keys(a, b);
        if ord != Ordering::Equal || stable {
            ord
        } else {
            let lr = a.cmp(b);
            if last_rev { lr.reverse() } else { lr }
        }
    };
    // Check mode (-c / -C) uses the same tie-break as sorting and merging.
    if check {
        for idx in 1..lines.len() {
            let ord = cmp_full(lines[idx - 1], lines[idx]);
            let bad = if unique { ord != Ordering::Less } else { ord == Ordering::Greater };
            if bad {
                if !check_quiet {
                    io.errf(format_args!("sort: disorder at line {}\n", idx + 1));
                }
                return 1;
            }
        }
        return 0;
    }

    if merge {
        // GNU sort -m: k-way merge of already-sorted input files (preserving intra-file order)
        let runs: Vec<Vec<&[u8]>> = bufs.iter().map(|b| split_records(b, sep)).collect();
        let mut pos = vec![0usize; runs.len()];
        let mut merged: Vec<&[u8]> = Vec::with_capacity(runs.iter().map(Vec::len).sum());
        loop {
            if eff_limit.is_some_and(|k| merged.len() >= k) { break; }
            let mut best: Option<usize> = None;
            for r in 0..runs.len() {
                if pos[r] >= runs[r].len() { continue; }
                best = match best {
                    None => Some(r),
                    Some(b) => {
                        if cmp_full(runs[r][pos[r]], runs[b][pos[b]]) == Ordering::Less {
                            Some(r)
                        } else {
                            Some(b)
                        }
                    }
                };
            }
            let Some(b) = best else { break };
            let line = runs[b][pos[b]];
            pos[b] += 1;
            if unique {
                if let Some(&prev) = merged.last() {
                    if cmp_keys(prev, line) == Ordering::Equal {
                        continue;
                    }
                }
            }
            merged.push(line);
        }
        lines = merged;
    } else {
        // Store numeric keys densely: one f64 per line instead of a tagged
        // union per line. Both layouts share the stable index sort below.
        let width = keys.len().max(1);
        let single = keys.first().filter(|k| k.has_own_flags).map_or(&gflags, |k| &k.flags);
        let mut numbers = Vec::new();
        let mut table = Vec::new();
        if width == 1 && single.numeric {
            numbers.reserve_exact(lines.len());
            for &line in &lines {
                let value = keys.first().map_or(line, |k| extract_key(line, k, delim, single.ignore_blanks));
                numbers.push(leading_num(value).0);
            }
        } else {
            table.reserve_exact(lines.len() * width);
            for &line in &lines {
                if keys.is_empty() {
                    table.push(PreKey::build(line, &gflags, rand_seed));
                } else {
                    for k in &keys {
                        let fl = if k.has_own_flags { &k.flags } else { &gflags };
                        table.push(PreKey::build(extract_key(line, k, delim, fl.ignore_blanks), fl, rand_seed));
                    }
                }
            }
        }
        let compare = |i: usize, j: usize| {
            if !numbers.is_empty() {
                let ord = numbers[i].partial_cmp(&numbers[j]).unwrap_or(Ordering::Equal);
                return if single.reverse { ord.reverse() } else { ord };
            }
            if width == 1 { return table[i].cmp_with(&table[j], single.reverse); }
            for (k, spec) in keys.iter().enumerate() {
                let reverse = if spec.has_own_flags { spec.flags.reverse } else { gflags.reverse };
                let ord = table[i * width + k].cmp_with(&table[j * width + k], reverse);
                if ord != Ordering::Equal { return ord; }
            }
            Ordering::Equal
        };
        let mut order: Vec<_> = (0..lines.len()).collect();
        order.sort_by(|&i, &j| {
            let ord = compare(i, j);
            if ord != Ordering::Equal || stable { ord }
            else if gflags.reverse { lines[j].cmp(lines[i]) }
            else { lines[i].cmp(lines[j]) }
        });
        if unique { order.dedup_by(|a, b| compare(*a, *b) == Ordering::Equal); }
        if let Some(k) = eff_limit { order.truncate(k); }
        lines = order.into_iter().map(|i| lines[i]).collect();
    }

    write_sort_out(out_file, io, cwd, &mut |w| {
        for l in &lines {
            w.write_all(l)?;
            w.write_all(&[sep])?;
        }
        w.flush()
    })
}

// ========================================================================= uniq

#[inline(never)]
fn utf8_char_offset(s: &[u8], mut n: usize) -> usize {
    let mut i = 0;
    while i < s.len() && n > 0 {
        let len = match std::str::from_utf8(&s[i..(i + 4).min(s.len())]) {
            Ok(v) => v.chars().next().map_or(1, char::len_utf8),
            Err(e) if e.valid_up_to() > 0 => {
                std::str::from_utf8(&s[i..i + e.valid_up_to()]).unwrap().chars().next().map_or(1, char::len_utf8)
            }
            Err(_) => 1,
        };
        i += len;
        n -= 1;
    }
    i
}

#[inline(never)]
fn parse_usize_opt(v: Option<&str>, cmd: &str, opt: &str, io: &Io) -> Option<usize> {
    let Some(s) = v else {
        crate::applets::err_opt_arg(io, cmd, opt);
        return None;
    };
    match s.parse::<usize>() {
        Ok(n) => Some(n),
        Err(_) => {
            io.errf(format_args!("{}: invalid number '{}' for '{}'\n", cmd, s, opt));
            None
        }
    }
}

#[inline(never)]
pub fn uniq_with_locale(args: &[String], io: &Io, cwd: &Path, c_locale: bool) -> i32 {
    let (mut count, mut icase, mut zero) = (false, false, false);
    // GNU uniq 3-boolean model: output_unique, output_first_repeated, output_later_repeated
    let (mut out_unique, mut out_first_rep, mut out_later_rep) = (true, true, false);
    let mut delimit_groups: u8 = 0; // 0=none, 1=prepend, 2=separate
    let mut grouping: u8 = 0;       // 0=off, 1=separate, 2=prepend, 3=append, 4=both
    let mut used_filter_opt = false;
    let (mut skip_fields, mut skip_chars, mut check_chars) = (0usize, 0usize, None::<usize>);
    let mut files = Vec::new();
    let mut done = false;
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        if !done && a == "--" { done = true; }
        else if !done && a.starts_with('-') && a != "-" {
            if a == "--count" { count = true; used_filter_opt = true; }
            else if a == "--repeated" { out_unique = false; used_filter_opt = true; }
            else if a == "--all-repeated" { out_unique = false; out_later_rep = true; delimit_groups = 0; used_filter_opt = true; }
            else if let Some(v) = a.strip_prefix("--all-repeated=") {
                delimit_groups = match v {
                    "none" => 0, "prepend" => 1, "separate" => 2,
                    _ => { io.errf(format_args!("uniq: invalid argument '{}' for '--all-repeated'\n", v)); return 1; }
                };
                out_unique = false; out_later_rep = true; used_filter_opt = true;
            } else if a == "--group" { grouping = 1; }
            else if let Some(v) = a.strip_prefix("--group=") {
                grouping = match v {
                    "separate" => 1, "prepend" => 2, "append" => 3, "both" => 4,
                    _ => { io.errf(format_args!("uniq: invalid argument '{}' for '--group'\n", v)); return 1; }
                };
            } else if a == "--unique" { out_first_rep = false; used_filter_opt = true; }
            else if a == "--ignore-case" { icase = true; }
            else if a == "--zero-terminated" { zero = true; }
            else if let Some((k, inline)) = a.strip_prefix("--skip-fields=").map(|v| (b'f', Some(v)))
                .or_else(|| (a == "--skip-fields").then_some((b'f', None)))
                .or_else(|| a.strip_prefix("--skip-chars=").map(|v| (b's', Some(v))))
                .or_else(|| (a == "--skip-chars").then_some((b's', None)))
                .or_else(|| a.strip_prefix("--check-chars=").map(|v| (b'w', Some(v))))
                .or_else(|| (a == "--check-chars").then_some((b'w', None)))
            {
                let v = inline.or_else(|| { i += 1; args.get(i).map(|s| s.as_str()) });
                let Some(n) = parse_usize_opt(v, "uniq", a, io) else { return 1; };
                match k { b'f' => skip_fields = n, b's' => skip_chars = n, _ => check_chars = Some(n) }
            } else if !a.starts_with("--") {
                let bs = a.as_bytes();
                let mut k = 1;
                while k < bs.len() {
                    match bs[k] {
                        b'c' => { count = true; used_filter_opt = true; }
                        b'd' => { out_unique = false; used_filter_opt = true; }
                        b'D' => { out_unique = false; out_later_rep = true; delimit_groups = 0; used_filter_opt = true; }
                        b'u' => { out_first_rep = false; used_filter_opt = true; }
                        b'i' => icase = true,
                        b'z' => zero = true,
                        b'f' | b's' | b'w' => {
                            let ch = bs[k];
                            let v = if k + 1 < bs.len() { Some(&a[k + 1..]) } else { i += 1; args.get(i).map(|s| s.as_str()) };
                            let Some(n) = parse_usize_opt(v, "uniq", &a[k..k + 1], io) else { return 1; };
                            match ch { b'f' => skip_fields = n, b's' => skip_chars = n, _ => check_chars = Some(n) }
                            break;
                        }
                        c => { crate::applets::err_invalid_opt(io, "uniq", c as char); return 1; }
                    }
                    k += 1;
                }
            } else { crate::applets::err_unrec_opt(io, "uniq", a); return 1; }
        } else {
            files.push(a.to_string());
        }
        i += 1;
    }
    if files.len() > 2 {
        io.errf(format_args!("uniq: extra operand '{}'\n", files[2]));
        return 1;
    }
    if grouping != 0 && used_filter_opt {
        io.err("uniq: --group is mutually exclusive with -c/-d/-D/-u\n");
        return 1;
    }
    if count && out_later_rep {
        io.err("uniq: printing all duplicated lines and repeat counts is meaningless\n");
        return 1;
    }
    let inp = files.first().map(|s| s.as_str()).unwrap_or("-");
    let data = match read_all_input(inp, io, cwd, "uniq") { Ok(d) => d, Err(()) => return 1 };
    let sep = if zero { 0u8 } else { b'\n' };
    let lines = split_records(&data, sep);

    let key_of = |l: &[u8]| -> Vec<u8> {
        let mut p = 0;
        for _ in 0..skip_fields {
            while p < l.len() && matches!(l[p], b' ' | b'\t' | b'\n') { p += 1; }
            while p < l.len() && !matches!(l[p], b' ' | b'\t' | b'\n') { p += 1; }
        }
        let s = &l[p.min(l.len())..];
        let s = if skip_chars == 0 {
            s
        } else if c_locale {
            &s[skip_chars.min(s.len())..]
        } else {
            &s[utf8_char_offset(s, skip_chars)..]
        };
        let s = match check_chars {
            Some(w) if c_locale => &s[..w.min(s.len())],
            Some(w) => &s[..utf8_char_offset(s, w)],
            None => s,
        };
        if icase { s.iter().map(|b| b.to_ascii_lowercase()).collect() } else { s.to_vec() }
    };

    let mut out_bytes = Vec::new();
    let mut idx = 0;
    let mut first_group = true;
    while idx < lines.len() {
        let k = key_of(lines[idx]);
        let mut j = idx + 1;
        while j < lines.len() && key_of(lines[j]) == k { j += 1; }
        let cnt = j - idx;
        if grouping != 0 {
            if grouping == 2 || grouping == 4 || ((grouping == 1 || grouping == 3) && !first_group) {
                out_bytes.push(sep);
            }
            first_group = false;
            for m in idx..j {
                out_bytes.extend_from_slice(lines[m]);
                out_bytes.push(sep);
            }
        } else if cnt == 1 {
            if out_unique {
                if count { let _ = write!(out_bytes, "{:7} ", cnt); }
                out_bytes.extend_from_slice(lines[idx]);
                out_bytes.push(sep);
            }
        } else {
            let emit_any = out_first_rep || out_later_rep;
            if emit_any && delimit_groups != 0 {
                if delimit_groups == 1 || !first_group {
                    out_bytes.push(sep);
                }
                first_group = false;
            }
            if out_first_rep {
                if count { let _ = write!(out_bytes, "{:7} ", cnt); }
                out_bytes.extend_from_slice(lines[idx]);
                out_bytes.push(sep);
            }
            if out_later_rep {
                for m in (idx + 1)..j {
                    out_bytes.extend_from_slice(lines[m]);
                    out_bytes.push(sep);
                }
            }
        }
        idx = j;
    }
    if (grouping == 3 || grouping == 4) && !first_group {
        out_bytes.push(sep);
    }

    if let Some(of) = files.get(1) {
        if of != "-" {
            let p = path::resolve(cwd, of);
            if let Err(e) = std::fs::write(&p, &out_bytes) {
                crate::applets::err_io(io, "uniq", of, &e);
                return 1;
            }
            return 0;
        }
    }
    let Some(mut bw) = out_writer(io) else { return 1 };
    finish_w(bw.write_all(&out_bytes).and_then(|_| bw.flush()), 0)
}

// ========================================================================= cut

fn parse_ranges(spec: &str) -> Result<Vec<(usize, Option<usize>)>, String> {
    let mut out = Vec::new();
    for part in spec.split(',') {
        if part.is_empty() { continue; }
        if let Some((a, b)) = part.split_once('-') {
            let lo = if a.is_empty() { 1 } else { a.parse::<usize>().map_err(|_| part.to_string())? };
            let hi = if b.is_empty() { None } else { Some(b.parse::<usize>().map_err(|_| part.to_string())?) };
            if lo == 0 || hi == Some(0) { return Err(part.to_string()); }
            out.push((lo, hi));
        } else {
            let n = part.parse::<usize>().map_err(|_| part.to_string())?;
            if n == 0 { return Err(part.to_string()); }
            out.push((n, Some(n)));
        }
    }
    if out.is_empty() { return Err(spec.to_string()); }
    Ok(out)
}

fn normalize_ranges(mut ranges: Vec<(usize, Option<usize>)>, complement: bool) -> Vec<(usize, Option<usize>)> {
    crate::applets::sort_cold(&mut ranges, |&(a0, a1), &(b0, b1)| {
        (a0, a1.unwrap_or(usize::MAX)).cmp(&(b0, b1.unwrap_or(usize::MAX)))
    });
    let mut merged: Vec<(usize, Option<usize>)> = Vec::with_capacity(ranges.len());
    for (lo, hi) in ranges {
        if let Some(last) = merged.last_mut() {
            let overlap = match last.1 {
                None => true,
                Some(prev_hi) => if complement { lo <= prev_hi.saturating_add(1) } else { lo <= prev_hi },
            };
            if overlap {
                last.1 = match (last.1, hi) {
                    (None, _) | (_, None) => None,
                    (Some(a), Some(b)) => Some(a.max(b)),
                };
                continue;
            }
        }
        merged.push((lo, hi));
    }
    if !complement {
        return merged;
    }
    let mut comp = Vec::new();
    let mut cur = 1usize;
    for (lo, hi) in merged {
        if cur < lo {
            comp.push((cur, Some(lo - 1)));
        }
        match hi {
            Some(h) => cur = h.saturating_add(1),
            None => return comp,
        }
    }
    comp.push((cur, None));
    comp
}

fn write_byte_ranges(buf: &[u8], ranges: &[(usize, Option<usize>)], odel: &[u8], out: &mut impl Write) -> std::io::Result<()> {
    let mut first = true;
    let len = buf.len();
    for &(lo, hi) in ranges {
        let s = lo - 1;
        if s >= len { break; }
        let e = hi.map_or(len, |h| h.min(len));
        if s >= e { continue; }
        if !first && !odel.is_empty() { out.write_all(odel)?; }
        out.write_all(&buf[s..e])?;
        first = false;
    }
    Ok(())
}

fn in_ranges(idx1: usize, ranges: &[(usize, Option<usize>)]) -> bool {
    ranges.iter().any(|&(lo, hi)| idx1 >= lo && hi.map_or(true, |h| idx1 <= h))
}

#[inline(never)]
pub fn cut(args: &[String], io: &Io, cwd: &Path) -> i32 {
    let mut mode: Option<char> = None;
    let mut spec = String::new();
    let mut delim = "\t".to_string();
    let mut out_delim: Option<String> = None;
    let mut only_delim = false;
    let mut complement = false;
    let mut zero = false;
    let mut files = Vec::new();
    let mut done = false;
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        if !done && a == "--" { done = true; }
        else if !done && a.starts_with('-') && a != "-" {
            if a == "--complement" { complement = true; }
            else if a == "--only-delimited" { only_delim = true; }
            else if a == "--zero-terminated" { zero = true; }
            else if let Some(v) = a.strip_prefix("--output-delimiter=") { out_delim = Some(v.to_string()); }
            else if a == "--output-delimiter" { i += 1; out_delim = args.get(i).cloned(); }
            else if let Some(v) = a.strip_prefix("--delimiter=") { delim = v.to_string(); }
            else if let Some(v) = a.strip_prefix("--fields=") { mode = Some('f'); spec = v.to_string(); }
            else if let Some(v) = a.strip_prefix("--bytes=") { mode = Some('b'); spec = v.to_string(); }
            else if let Some(v) = a.strip_prefix("--characters=") { mode = Some('c'); spec = v.to_string(); }
            else if !a.starts_with("--") {
                let bs = a.as_bytes();
                let mut k = 1;
                while k < bs.len() {
                    match bs[k] {
                        b'b' | b'c' | b'f' => {
                            mode = Some(bs[k] as char);
                            spec = if k + 1 < bs.len() { a[k + 1..].to_string() } else { i += 1; args.get(i).cloned().unwrap_or_default() };
                            break;
                        }
                        b'd' => {
                            delim = if k + 1 < bs.len() { a[k + 1..].to_string() } else { i += 1; args.get(i).cloned().unwrap_or_default() };
                            break;
                        }
                        b's' => only_delim = true,
                        b'z' => zero = true,
                        b'n' => {}
                        c => { crate::applets::err_invalid_opt(io, "cut", c as char); return 1; }
                    }
                    k += 1;
                }
            } else { crate::applets::err_unrec_opt(io, "cut", a); return 1; }
        } else {
            files.push(a.to_string());
        }
        i += 1;
    }
    let mode = match mode { Some(m) => m, None => { io.err("cut: you must specify a list of bytes, characters, or fields\n"); return 1; } };
    let ranges = match parse_ranges(&spec) {
        Ok(r) => normalize_ranges(r, complement),
        Err(e) => { io.errf(format_args!("cut: invalid range '{}'\n", e)); return 1; }
    };
    if files.is_empty() { files.push("-".into()); }
    let sep = if zero { 0u8 } else { b'\n' };
    let odel = out_delim.as_deref().unwrap_or(if mode == 'f' { delim.as_str() } else { "" });
    let Some(mut out) = out_writer(io) else { return 1 };
    let mut st = 0;

    for f in &files {
        let rd = match open_reader(f, io, cwd, "cut") { Ok(r) => r, Err(_) => { st = 1; continue; } };
        let mut br = BufReader::with_capacity(64 * 1024, rd);
        let mut buf = Vec::new();
        loop {
            buf.clear();
            match br.read_until(sep, &mut buf) {
                Ok(0) => break,
                Ok(_) => {}
                Err(e) => { crate::applets::err_io(io, "cut", f, &e); st = 1; break; }
            }
            if buf.last() == Some(&sep) { buf.pop(); }
            let r = (|| -> std::io::Result<()> {
                match mode {
                    'b' => {
                        write_byte_ranges(&buf, &ranges, odel.as_bytes(), &mut out)?;
                        out.write_all(&[sep])
                    }
                    'c' => {
                        match std::str::from_utf8(&buf) {
                            Ok(s) => {
                                let mut cbuf = [0u8; 4];
                                let mut first = true;
                                let mut ri = 0usize;
                                let mut in_cur = false;
                                for (idx, ch) in s.chars().enumerate() {
                                    let pos = idx + 1;
                                    while ri < ranges.len() && ranges[ri].1.is_some_and(|h| pos > h) {
                                        ri += 1;
                                        in_cur = false;
                                    }
                                    if ri >= ranges.len() { break; }
                                    if pos >= ranges[ri].0 {
                                        if !in_cur && !first && !odel.is_empty() {
                                            out.write_all(odel.as_bytes())?;
                                        }
                                        out.write_all(ch.encode_utf8(&mut cbuf).as_bytes())?;
                                        first = false;
                                        in_cur = true;
                                    }
                                }
                            }
                            Err(_) => write_byte_ranges(&buf, &ranges, odel.as_bytes(), &mut out)?,
                        }
                        out.write_all(&[sep])
                    }
                    _ => {
                        let dbytes = delim.as_bytes();
                        if dbytes.len() == 1 {
                            let db = dbytes[0];
                            if !buf.contains(&db) {
                                if !only_delim {
                                    out.write_all(&buf)?;
                                    out.write_all(&[sep])?;
                                }
                                return Ok(());
                            }
                            let mut first = true;
                            for (idx, field) in buf.split(|&b| b == db).enumerate() {
                                if in_ranges(idx + 1, &ranges) {
                                    if !first { out.write_all(odel.as_bytes())?; }
                                    out.write_all(field)?;
                                    first = false;
                                }
                            }
                            out.write_all(&[sep])
                        } else if !dbytes.is_empty() {
                            // Byte-safe multi-byte delimiter splitting
                            let mut fields: Vec<&[u8]> = Vec::new();
                            let mut pos = 0usize;
                            while let Some(rel) = buf[pos..].windows(dbytes.len()).position(|w| w == dbytes) {
                                fields.push(&buf[pos..pos + rel]);
                                pos += rel + dbytes.len();
                            }
                            if fields.is_empty() {
                                if !only_delim {
                                    out.write_all(&buf)?;
                                    out.write_all(&[sep])?;
                                }
                                return Ok(());
                            }
                            fields.push(&buf[pos..]);
                            let mut first = true;
                            for (idx, field) in fields.into_iter().enumerate() {
                                if in_ranges(idx + 1, &ranges) {
                                    if !first { out.write_all(odel.as_bytes())?; }
                                    out.write_all(field)?;
                                    first = false;
                                }
                            }
                            out.write_all(&[sep])
                        } else {
                            if !only_delim {
                                out.write_all(&buf)?;
                                out.write_all(&[sep])?;
                            }
                            Ok(())
                        }
                    }
                }
            })();
            if let Err(e) = r { return finish_w(Err(e), st); }
        }
    }
    finish_w(out.flush(), st)
}

// ========================================================================= tr

fn expand_tr_set(s: &str, target_len: Option<usize>) -> Vec<u8> {
    let b = s.as_bytes();
    let mut out: Vec<u8> = Vec::new();
    let mut i = 0;
    let parse_atom = |b: &[u8], i: &mut usize| -> u8 {
        if b[*i] == b'\\' && *i + 1 < b.len() {
            *i += 1;
            let c = b[*i];
            match c {
                b'a' => { *i += 1; 0x07 }
                b'b' => { *i += 1; 0x08 }
                b'f' => { *i += 1; 0x0c }
                b'n' => { *i += 1; b'\n' }
                b'r' => { *i += 1; b'\r' }
                b't' => { *i += 1; b'\t' }
                b'v' => { *i += 1; 0x0b }
                b'\\' => { *i += 1; b'\\' }
                b'0'..=b'7' => {
                    let mut v = 0u32;
                    let mut cnt = 0;
                    while *i < b.len() && cnt < 3 && (b'0'..=b'7').contains(&b[*i]) {
                        v = v * 8 + (b[*i] - b'0') as u32;
                        *i += 1;
                        cnt += 1;
                    }
                    (v & 0xff) as u8
                }
                other => { *i += 1; other }
            }
        } else {
            let c = b[*i];
            *i += 1;
            c
        }
    };
    let mut star_pos: Option<(usize, u8)> = None;
    while i < b.len() {
        if b[i] == b'[' && i + 2 < b.len() && b[i + 1] == b':' {
            if let Some(rel) = s[i + 2..].find(":]") {
                let cls = &s[i + 2..i + 2 + rel];
                match cls {
                    "alnum" => { out.extend(b'0'..=b'9'); out.extend(b'A'..=b'Z'); out.extend(b'a'..=b'z'); }
                    "alpha" => { out.extend(b'A'..=b'Z'); out.extend(b'a'..=b'z'); }
                    "blank" => { out.push(b'\t'); out.push(b' '); }
                    "cntrl" => { out.extend(0u8..=31); out.push(127); }
                    "digit" => out.extend(b'0'..=b'9'),
                    "graph" => out.extend(33u8..=126),
                    "lower" => out.extend(b'a'..=b'z'),
                    "print" => out.extend(32u8..=126),
                    "punct" => {
                        for c in 33u8..=126 {
                            if !c.is_ascii_alphanumeric() { out.push(c); }
                        }
                    }
                    "space" => out.extend([b'\t', b'\n', 0x0b, 0x0c, b'\r', b' ']),
                    "upper" => out.extend(b'A'..=b'Z'),
                    "xdigit" => { out.extend(b'0'..=b'9'); out.extend(b'A'..=b'F'); out.extend(b'a'..=b'f'); }
                    _ => {}
                }
                i += 2 + rel + 2;
                continue;
            }
        }
        // [c*n] or [c*]
        if b[i] == b'[' && i + 3 < b.len() {
            let mut j = i + 1;
            let ch = parse_atom(b, &mut j);
            if j < b.len() && b[j] == b'*' {
                if let Some(rel) = b[j + 1..].iter().position(|&x| x == b']') {
                    let num_s = std::str::from_utf8(&b[j + 1..j + 1 + rel]).unwrap_or("");
                    if num_s.is_empty() || num_s == "0" {
                        star_pos = Some((out.len(), ch));
                    } else if let Ok(n) = if num_s.starts_with('0') { usize::from_str_radix(num_s, 8) } else { num_s.parse::<usize>() } {
                        for _ in 0..n { out.push(ch); }
                    }
                    i = j + 1 + rel + 1;
                    continue;
                }
            }
        }
        let c1 = parse_atom(b, &mut i);
        if i + 1 < b.len() && b[i] == b'-' {
            i += 1;
            let c2 = parse_atom(b, &mut i);
            if c1 <= c2 {
                for c in c1..=c2 { out.push(c); }
            }
        } else {
            out.push(c1);
        }
    }
    if let (Some((pos, ch)), Some(tlen)) = (star_pos, target_len) {
        if tlen > out.len() {
            let pad = tlen - out.len();
            out.splice(pos..pos, std::iter::repeat(ch).take(pad));
        }
    }
    out
}

#[inline(never)]
pub fn tr(args: &[String], io: &Io) -> i32 {
    let (mut delete, mut squeeze, mut complement, mut truncate) = (false, false, false, false);
    let mut sets = Vec::new();
    let mut done = false;
    for a in args {
        if !done && a == "--" { done = true; }
        else if !done && a.starts_with('-') && a.len() > 1 {
            match a.as_str() {
                "--delete" => delete = true,
                "--squeeze-repeats" => squeeze = true,
                "--complement" => complement = true,
                "--truncate-set1" => truncate = true,
                s if !s.starts_with("--") => {
                    for c in s[1..].chars() {
                        match c {
                            'd' => delete = true,
                            's' => squeeze = true,
                            'c' | 'C' => complement = true,
                            't' => truncate = true,
                            _ => { crate::applets::err_invalid_opt(io, "tr", c); return 1; }
                        }
                    }
                }
                _ => { crate::applets::err_unrec_opt(io, "tr", a); return 1; }
            }
        } else {
            sets.push(a.clone());
        }
    }
    if sets.is_empty() {
        io.err("tr: missing operand\n");
        return 1;
    }
    let max_ops = if delete && !squeeze { 1 } else { 2 };
    if sets.len() > max_ops {
        io.errf(format_args!("tr: extra operand '{}'\n", sets[max_ops]));
        return 1;
    }
    if ((delete && squeeze) || (!delete && !squeeze)) && sets.len() < 2 {
        io.errf(format_args!("tr: missing operand after '{}'\n", sets[0]));
        return 1;
    }
    let mut s1 = expand_tr_set(&sets[0], None);
    if complement {
        let mut present = [false; 256];
        for &b in &s1 { present[b as usize] = true; }
        s1 = (0u8..=255).filter(|&b| !present[b as usize]).collect();
    }
    let s2 = sets.get(1).map(|x| expand_tr_set(x, Some(s1.len()))).unwrap_or_default();

    let mut del_tbl = [false; 256];
    let mut sq_tbl = [false; 256];
    let mut map = [0u8; 256];
    for b in 0..256 { map[b] = b as u8; }

    if delete {
        for &b in &s1 { del_tbl[b as usize] = true; }
        if squeeze {
            for &b in &s2 { sq_tbl[b as usize] = true; }
        }
    } else if sets.len() >= 2 {
        let len = if truncate { s1.len().min(s2.len()) } else { s1.len() };
        let last2 = *s2.last().unwrap_or(&0);
        for k in 0..len {
            let to = s2.get(k).copied().unwrap_or(last2);
            map[s1[k] as usize] = to;
        }
        if squeeze {
            for &b in &s2 { sq_tbl[b as usize] = true; }
        }
    } else if squeeze {
        for &b in &s1 { sq_tbl[b as usize] = true; }
    }

    let mut inp = match io.fds[0].as_deref() { Some(f) => f, None => return 1 };
    let Some(mut out) = out_writer(io) else { return 1 };
    let mut rbuf = vec![0u8; 64 * 1024];
    let mut wbuf = Vec::with_capacity(64 * 1024);
    let mut prev: Option<u8> = None;

    loop {
        let n = match inp.read(&mut rbuf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => { io.errf(format_args!("tr: {}\n", io_err(&e))); return 1; }
        };
        wbuf.clear();
        for &b in &rbuf[..n] {
            if delete && del_tbl[b as usize] {
                continue;
            }
            let c = if delete { b } else { map[b as usize] };
            if squeeze && sq_tbl[c as usize] && prev == Some(c) {
                continue;
            }
            prev = Some(c);
            wbuf.push(c);
        }
        if let Err(e) = out.write_all(&wbuf) {
            return finish_w(Err(e), 0);
        }
    }
    finish_w(out.flush(), 0)
}

// ========================================================================= tee

#[inline(never)]
pub fn tee(args: &[String], io: &Io, cwd: &Path) -> i32 {
    let mut append = false;
    let mut files = Vec::new();
    let mut done = false;
    for a in args {
        if !done && a == "--" { done = true; }
        else if !done && a.starts_with('-') && a != "-" {
            match a.as_str() {
                "-a" | "--append" => append = true,
                "-i" | "--ignore-interrupts" | "-p" => {}
                s if !s.starts_with("--") => {
                    for c in s[1..].chars() {
                        match c {
                            'a' => append = true,
                            'i' | 'p' => {}
                            _ => { crate::applets::err_invalid_opt(io, "tee", c); return 1; }
                        }
                    }
                }
                _ => { crate::applets::err_unrec_opt(io, "tee", a); return 1; }
            }
        } else {
            files.push(a.clone());
        }
    }
    let mut st = 0;
    let mut outs: Vec<BufWriter<File>> = Vec::new();
    for f in &files {
        let p = path::resolve(cwd, f);
        let res = crate::umask::open_create(&p, OpenOptions::new().create(true).write(true).append(append).truncate(!append));
        match res {
            Ok(fh) => outs.push(BufWriter::with_capacity(32 * 1024, fh)),
            Err(e) => { crate::applets::err_io(io, "tee", f, &e); st = 1; }
        }
    }
    let mut inp = match io.fds[0].as_deref() { Some(f) => f, None => return 1 };
    let Some(mut stdout_w) = out_writer(io) else { return 1 };
    let mut buf = vec![0u8; 64 * 1024];
    let mut stdout_broken = false;
    loop {
        let n = match inp.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => { st = 1; break; }
        };
        if !stdout_broken {
            if let Err(e) = stdout_w.write_all(&buf[..n]) {
                if is_broken(&e) { stdout_broken = true; } else { st = 1; }
            }
        }
        for w in &mut outs {
            if w.write_all(&buf[..n]).is_err() { st = 1; }
        }
    }
    for w in &mut outs { let _ = w.flush(); }
    if !stdout_broken {
        let r = stdout_w.flush();
        if let Err(e) = r { return finish_w(Err(e), st); }
    }
    st
}

// ========================================================================= tac

fn rfind_bytes(hay: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.len() == 1 {
        return memchr::memrchr(needle[0], hay);
    }
    if needle.len() > hay.len() {
        return None;
    }
    let last = *needle.last()?;
    let mut end = hay.len();
    while end >= needle.len() {
        let p = memchr::memrchr(last, &hay[needle.len() - 1..end])? + (needle.len() - 1);
        let start = p + 1 - needle.len();
        if &hay[start..p + 1] == needle {
            return Some(start);
        }
        end = p;
    }
    None
}

#[inline(never)]
pub fn tac(args: &[String], io: &Io, cwd: &Path) -> i32 {
    let mut sep = b"\n".to_vec();
    let mut before = false;
    let mut files = Vec::new();
    let mut done = false;
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        if !done && a == "--" { done = true; }
        else if !done && a.starts_with('-') && a != "-" {
            if a == "-b" || a == "--before" { before = true; }
            else if a == "-s" || a == "--separator" {
                i += 1;
                match args.get(i) {
                    Some(v) => sep = v.as_bytes().to_vec(),
                    None => { io.err("tac: option requires an argument -- 's'\n"); return 1; }
                }
            }
            else if let Some(v) = a.strip_prefix("--separator=").or_else(|| a.strip_prefix("-s")) { sep = v.as_bytes().to_vec(); }
            else { crate::applets::err_invalid_opt_str(io, "tac", a); return 1; }
        } else {
            files.push(a.to_string());
        }
        i += 1;
    }
    if sep.is_empty() { sep.push(0); }
    if files.is_empty() { files.push("-".into()); }
    let Some(mut out) = out_writer(io) else { return 1 };
    let mut st = 0;
    let slen = sep.len();
    for f in &files {
        let data = match read_all_input(f, io, cwd, "tac") { Ok(d) => d, Err(()) => { st = 1; continue; } };
        if data.is_empty() { continue; }
        if before {
            let mut end = data.len();
            while end > 0 {
                if let Some(p) = rfind_bytes(&data[..end], &sep) {
                    if let Err(e) = out.write_all(&data[p..end]) { return finish_w(Err(e), st); }
                    end = p;
                } else {
                    if let Err(e) = out.write_all(&data[..end]) { return finish_w(Err(e), st); }
                    break;
                }
            }
        } else {
            let mut end = data.len();
            let mut limit = if end >= slen && &data[end - slen..end] == sep.as_slice() { end - slen } else { end };
            loop {
                if let Some(p) = rfind_bytes(&data[..limit], &sep) {
                    if let Err(e) = out.write_all(&data[p + slen..end]) { return finish_w(Err(e), st); }
                    end = p + slen;
                    limit = p;
                } else {
                    if let Err(e) = out.write_all(&data[..end]) { return finish_w(Err(e), st); }
                    break;
                }
            }
        }
    }
    finish_w(out.flush(), st)
}

// ========================================================================= paste

#[inline(never)]
pub fn paste(args: &[String], io: &Io, cwd: &Path) -> i32 {
    let mut delims: Vec<u8> = vec![b'\t'];
    let mut serial = false;
    let mut zero = false;
    let mut files = Vec::new();
    let mut done = false;
    let mut i = 0;
    let parse_delims = |s: Option<&str>, opt: &str| -> Option<Vec<u8>> {
        let Some(s) = s else {
            crate::applets::err_opt_arg(io, "paste", opt);
            return None;
        };
        let mut v = Vec::new();
        let bs = s.as_bytes();
        let mut k = 0;
        while k < bs.len() {
            if bs[k] == b'\\' {
                if k + 1 >= bs.len() {
                    io.errf(format_args!("paste: delimiter list ends with an unescaped backslash: {}\n", s));
                    return None;
                }
                v.push(match bs[k + 1] {
                    b'n' => b'\n', b't' => b'\t', b'r' => b'\r', b'b' => 0x08,
                    b'f' => 0x0c, b'v' => 0x0b, b'\\' => b'\\', b'0' => 0, o => o,
                });
                k += 2;
            } else {
                v.push(bs[k]);
                k += 1;
            }
        }
        if v.is_empty() { v.push(0); }
        Some(v)
    };
    while i < args.len() {
        let a = args[i].as_str();
        if !done && a == "--" { done = true; }
        else if !done && a.starts_with('-') && a != "-" {
            if a == "--serial" { serial = true; }
            else if a == "--zero-terminated" { zero = true; }
            else if let Some(v) = a.strip_prefix("--delimiters=") {
                let Some(d) = parse_delims(Some(v), a) else { return 1; };
                delims = d;
            } else if a == "--delimiters" {
                i += 1;
                let Some(d) = parse_delims(args.get(i).map(|s| s.as_str()), a) else { return 1; };
                delims = d;
            } else if !a.starts_with("--") {
                let bs = a.as_bytes();
                let mut k = 1;
                while k < bs.len() {
                    match bs[k] {
                        b's' => serial = true,
                        b'z' => zero = true,
                        b'd' => {
                            let v = if k + 1 < bs.len() { Some(&a[k + 1..]) } else { i += 1; args.get(i).map(|s| s.as_str()) };
                            let Some(d) = parse_delims(v, "-d") else { return 1; };
                            delims = d;
                            break;
                        }
                        c => { crate::applets::err_invalid_opt(io, "paste", c as char); return 1; }
                    }
                    k += 1;
                }
            } else { crate::applets::err_unrec_opt(io, "paste", a); return 1; }
        } else {
            files.push(a.to_string());
        }
        i += 1;
    }
    if files.is_empty() { files.push("-".into()); }
    let sep = if zero { 0u8 } else { b'\n' };
    let Some(mut out) = out_writer(io) else { return 1 };

    if serial {
        let mut st = 0;
        for f in &files {
            let data = match read_all_input(f, io, cwd, "paste") { Ok(d) => d, Err(()) => { st = 1; continue; } };
            let lines = split_records(&data, sep);
            for (idx, l) in lines.iter().enumerate() {
                if idx > 0 {
                    let d = delims[(idx - 1) % delims.len()];
                    if d != 0 {
                        if let Err(e) = out.write_all(&[d]) { return finish_w(Err(e), st); }
                    }
                }
                if let Err(e) = out.write_all(l) { return finish_w(Err(e), st); }
            }
            if let Err(e) = out.write_all(&[sep]) { return finish_w(Err(e), st); }
        }
        return finish_w(out.flush(), st);
    }

    // Parallel mode: read stdin once if referenced
    let stdin_data = if files.iter().any(|f| f == "-") {
        match read_all_input("-", io, cwd, "paste") { Ok(d) => Some(d), Err(()) => return 1 }
    } else {
        None
    };
    let stdin_lines: Vec<&[u8]> = stdin_data.as_deref().map(|d| split_records(d, sep)).unwrap_or_default();
    let mut stdin_pos = 0usize;

    let mut file_bufs: Vec<Option<Vec<u8>>> = Vec::new();
    for f in &files {
        if f == "-" {
            file_bufs.push(None);
        } else {
            match read_all_input(f, io, cwd, "paste") {
                Ok(d) => file_bufs.push(Some(d)),
                Err(()) => return 1,
            }
        }
    }
    let mut file_lines: Vec<Vec<&[u8]>> = file_bufs.iter().map(|b| match b { Some(d) => split_records(d, sep), None => Vec::new() }).collect();
    let mut positions = vec![0usize; files.len()];
    loop {
        let mut any = false;
        let mut row: Vec<&[u8]> = Vec::with_capacity(files.len());
        for idx in 0..files.len() {
            if files[idx] == "-" {
                if stdin_pos < stdin_lines.len() {
                    row.push(stdin_lines[stdin_pos]);
                    stdin_pos += 1;
                    any = true;
                } else {
                    row.push(b"");
                }
            } else if positions[idx] < file_lines[idx].len() {
                row.push(file_lines[idx][positions[idx]]);
                positions[idx] += 1;
                any = true;
            } else {
                row.push(b"");
            }
        }
        if !any { break; }
        for (idx, cell) in row.iter().enumerate() {
            if idx > 0 {
                let d = delims[(idx - 1) % delims.len()];
                if d != 0 {
                    if let Err(e) = out.write_all(&[d]) { return finish_w(Err(e), 0); }
                }
            }
            if let Err(e) = out.write_all(cell) { return finish_w(Err(e), 0); }
        }
        if let Err(e) = out.write_all(&[sep]) { return finish_w(Err(e), 0); }
    }
    let _ = &mut file_lines;
    finish_w(out.flush(), 0)
}

// ========================================================================= comm

#[inline(never)]
pub fn comm(args: &[String], io: &Io, cwd: &Path) -> i32 {
    let (mut s1, mut s2, mut s3, mut icase, mut zero, mut total) = (false, false, false, false, false, false);
    // 0 = default (warn once per file + exit 1 at end), 1 = --check-order (stop immediately), 2 = --nocheck-order
    let mut order_mode: u8 = 0;
    let mut odel = "\t".to_string();
    let mut files = Vec::new();
    let mut done = false;
    for a in args {
        if !done && a == "--" { done = true; }
        else if !done && a.starts_with('-') && a != "-" {
            if a == "--total" { total = true; }
            else if a == "--zero-terminated" { zero = true; }
            else if a == "--check-order" { order_mode = 1; }
            else if a == "--nocheck-order" { order_mode = 2; }
            else if let Some(v) = a.strip_prefix("--output-delimiter=") { odel = v.to_string(); }
            else if !a.starts_with("--") {
                for c in a[1..].chars() {
                    match c {
                        '1' => s1 = true,
                        '2' => s2 = true,
                        '3' => s3 = true,
                        'i' => icase = true,
                        'z' => zero = true,
                        _ => { crate::applets::err_invalid_opt(io, "comm", c); return 1; }
                    }
                }
            } else {
                crate::applets::err_unrec_opt(io, "comm", a);
                return 1;
            }
        } else {
            files.push(a.clone());
        }
    }
    if files.len() != 2 {
        io.err("comm: requires two file operands\n");
        return 1;
    }
    let d1 = match read_all_input(&files[0], io, cwd, "comm") { Ok(d) => d, Err(()) => return 1 };
    let d2 = match read_all_input(&files[1], io, cwd, "comm") { Ok(d) => d, Err(()) => return 1 };
    let sep = if zero { 0u8 } else { b'\n' };
    let l1 = split_records(&d1, sep);
    let l2 = split_records(&d2, sep);
    let p2 = if s1 { "" } else { odel.as_str() };
    let p3 = format!("{}{}", if s1 { "" } else { odel.as_str() }, if s2 { "" } else { odel.as_str() });
    let Some(mut out) = out_writer(io) else { return 1 };
    let (mut i, mut j) = (0usize, 0usize);
    let (mut c1, mut c2, mut c3) = (0u64, 0u64, 0u64);
    let mut prev1: Option<&[u8]> = None;
    let mut prev2: Option<&[u8]> = None;
    let cmp_l = |a: &[u8], b: &[u8]| -> Ordering {
        if icase {
            a.iter().map(|x| x.to_ascii_lowercase()).cmp(b.iter().map(|x| x.to_ascii_lowercase()))
        } else {
            a.cmp(b)
        }
    };
    let (mut bad1, mut bad2) = (false, false);
    while i < l1.len() || j < l2.len() {
        if order_mode != 2 {
            if !bad1 && i < l1.len() && prev1.is_some_and(|p| cmp_l(l1[i], p) == Ordering::Less) {
                let _ = out.flush();
                io.err("comm: file 1 is not in sorted order\n");
                bad1 = true;
                if order_mode == 1 {
                    return 1;
                }
            }
            if !bad2 && j < l2.len() && prev2.is_some_and(|p| cmp_l(l2[j], p) == Ordering::Less) {
                let _ = out.flush();
                io.err("comm: file 2 is not in sorted order\n");
                bad2 = true;
                if order_mode == 1 {
                    return 1;
                }
            }
        }
        let ord = if i >= l1.len() { Ordering::Greater }
            else if j >= l2.len() { Ordering::Less }
            else { cmp_l(l1[i], l2[j]) };
        let r = match ord {
            Ordering::Less => {
                c1 += 1;
                let line = l1[i]; prev1 = Some(line); i += 1;
                if !s1 { out.write_all(line).and_then(|_| out.write_all(&[sep])) } else { Ok(()) }
            }
            Ordering::Greater => {
                c2 += 1;
                let line = l2[j]; prev2 = Some(line); j += 1;
                if !s2 { out.write_all(p2.as_bytes()).and_then(|_| out.write_all(line)).and_then(|_| out.write_all(&[sep])) } else { Ok(()) }
            }
            Ordering::Equal => {
                c3 += 1;
                let line = l1[i]; prev1 = Some(l1[i]); prev2 = Some(l2[j]); i += 1; j += 1;
                if !s3 { out.write_all(p3.as_bytes()).and_then(|_| out.write_all(line)).and_then(|_| out.write_all(&[sep])) } else { Ok(()) }
            }
        };
        if let Err(e) = r { return finish_w(Err(e), 0); }
    }
    if total {
        let _ = write!(out, "{}{}{}{}{}{}total{}", c1, odel, c2, odel, c3, odel, sep as char);
    }
    let st = if bad1 || bad2 {
        let _ = out.flush();
        io.err("comm: input is not in sorted order\n");
        1
    } else {
        0
    };
    finish_w(out.flush(), st)
}

// ========================================================================= nl

enum NlStyle { All, NonEmpty, None, Regex(regex::Regex) }

#[inline(never)]
fn parse_nl_style(s: &str, which: &str, io: &Io) -> Option<NlStyle> {
    match s {
        "a" => Some(NlStyle::All),
        "t" => Some(NlStyle::NonEmpty),
        "n" => Some(NlStyle::None),
        _ if s.starts_with('p') => match regex::Regex::new(&ere_to_rust(&bre_to_ere(&s[1..]))) {
            Ok(re) => Some(NlStyle::Regex(re)),
            Err(_) => { io.err("nl: Invalid regular expression\n"); None }
        },
        _ => { io.errf(format_args!("nl: invalid {} numbering style: '{}'\n", which, s)); None }
    }
}

#[inline(never)]
pub fn nl(args: &[String], io: &Io, cwd: &Path) -> i32 {
    let mut body_s = "t".to_string();
    let mut head_s = "n".to_string();
    let mut foot_s = "n".to_string();
    let mut sec_delim = "\\:".to_string();
    let mut num_fmt = "rn".to_string(); // rn, ln, rz
    let mut width = 6usize;
    let mut sep_s = "\t".to_string();
    let mut start = 1i64;
    let mut incr = 1i64;
    let mut join_blank = 1usize;
    let mut no_renumber = false;
    let mut files = Vec::new();
    let mut done = false;
    let mut i = 0;
    const LONG_OPTS: &[(&str, u8)] = &[
        ("--body-numbering", b'b'), ("--header-numbering", b'h'), ("--footer-numbering", b'f'),
        ("--section-delimiter", b'd'), ("--number-format", b'n'), ("--number-width", b'w'),
        ("--join-blank-lines", b'l'), ("--number-separator", b's'),
        ("--starting-line-number", b'v'), ("--line-increment", b'i'),
    ];
    while i < args.len() {
        let a = args[i].as_str();
        if !done && a == "--" { done = true; }
        else if !done && a.starts_with('-') && a != "-" {
            let mut apply = |key: u8, val: Option<&str>| -> bool {
                let Some(v) = val else {
                    io.errf(format_args!("nl: option '-{}' requires an argument\n", key as char));
                    return false;
                };
                let bad_nl = |what: &str, val: &str| {
                    io.errf(format_args!("nl: invalid {}: '{}'\n", what, val));
                    false
                };
                match key {
                    b'b' => body_s = v.to_string(),
                    b'h' => head_s = v.to_string(),
                    b'f' => foot_s = v.to_string(),
                    b'd' => sec_delim = v.to_string(),
                    b'n' => num_fmt = v.to_string(),
                    b's' => sep_s = v.to_string(),
                    b'w' => match v.parse::<usize>() {
                        Ok(n) if n > 0 => width = n.min(65536),
                        _ => return bad_nl("line number field width", v),
                    },
                    b'l' => match v.parse::<usize>() {
                        Ok(n) if n > 0 => join_blank = n,
                        _ => return bad_nl("line number of blank lines", v),
                    },
                    b'v' => match v.parse::<i64>() {
                        Ok(n) => start = n,
                        Err(_) => return bad_nl("starting line number", v),
                    },
                    b'i' => match v.parse::<i64>() {
                        Ok(n) => incr = n,
                        Err(_) => return bad_nl("line number increment", v),
                    },
                    _ => return false,
                }
                true
            };
            if a == "--no-renumber" { no_renumber = true; }
            else if a.starts_with("--") {
                let (opt, inline) = match a.split_once('=') { Some((o, v)) => (o, Some(v)), None => (a, None) };
                let Some(&(_, key)) = LONG_OPTS.iter().find(|&&(o, _)| o == opt) else {
                    crate::applets::err_unrec_opt(io, "nl", a);
                    return 1;
                };
                let v = inline.or_else(|| { i += 1; args.get(i).map(|s| s.as_str()) });
                if !apply(key, v) { return 1; }
            } else {
                let bs = a.as_bytes();
                let mut k = 1;
                while k < bs.len() {
                    let ch = bs[k];
                    if ch == b'p' {
                        no_renumber = true;
                    } else if matches!(ch, b'b' | b'h' | b'f' | b'd' | b'n' | b'w' | b'l' | b's' | b'v' | b'i') {
                        let v = if k + 1 < bs.len() { Some(&a[k + 1..]) } else { i += 1; args.get(i).map(|s| s.as_str()) };
                        if !apply(ch, v) { return 1; }
                        break;
                    } else {
                        crate::applets::err_invalid_opt(io, "nl", ch as char);
                        return 1;
                    }
                    k += 1;
                }
            }
        } else {
            files.push(a.to_string());
        }
        i += 1;
    }
    if !matches!(num_fmt.as_str(), "ln" | "rn" | "rz") {
        io.errf(format_args!("nl: invalid line numbering format: '{}'\n", num_fmt));
        return 1;
    }
    let Some(head_st) = parse_nl_style(&head_s, "header", io) else { return 1; };
    let Some(body_st) = parse_nl_style(&body_s, "body", io) else { return 1; };
    let Some(foot_st) = parse_nl_style(&foot_s, "footer", io) else { return 1; };
    let styles = [head_st, body_st, foot_st];
    if sec_delim.chars().count() == 1 {
        sec_delim.push(':');
    }
    let delim_bytes = sec_delim.into_bytes();
    let m_head = delim_bytes.repeat(3);
    let m_body = delim_bytes.repeat(2);
    let m_foot = delim_bytes;
    if files.is_empty() { files.push("-".into()); }
    let Some(mut out) = out_writer(io) else { return 1 };
    let mut line_no = start;
    let mut section = 1usize; // 0=header, 1=body, 2=footer
    let mut blank_run = 0usize;
    let mut st = 0;
    let blank_pad = " ".repeat(width + sep_s.len());
    for f in &files {
        let data = match read_all_input(f, io, cwd, "nl") { Ok(d) => d, Err(()) => { st = 1; continue; } };
        for l in split_records(&data, b'\n') {
            if !m_foot.is_empty() {
                let next_sec = if l == m_head.as_slice() { Some(0) }
                    else if l == m_body.as_slice() { Some(1) }
                    else if l == m_foot.as_slice() { Some(2) }
                    else { None };
                if let Some(ns) = next_sec {
                    section = ns;
                    blank_run = 0;
                    if !no_renumber { line_no = start; }
                    if let Err(e) = out.write_all(b"\n") { return finish_w(Err(e), st); }
                    continue;
                }
            }
            let num_it = match &styles[section] {
                NlStyle::All => {
                    if l.is_empty() {
                        blank_run += 1;
                        if blank_run >= join_blank { blank_run = 0; true } else { false }
                    } else {
                        blank_run = 0;
                        true
                    }
                }
                NlStyle::None => false,
                NlStyle::NonEmpty => !l.is_empty(),
                NlStyle::Regex(re) => re.is_match(&String::from_utf8_lossy(l)),
            };
            let r = (|| -> std::io::Result<()> {
                if num_it {
                    match num_fmt.as_str() {
                        "ln" => write!(out, "{:<w$}{}", line_no, sep_s, w = width)?,
                        "rz" => write!(out, "{:0w$}{}", line_no, sep_s, w = width)?,
                        _ => write!(out, "{:>w$}{}", line_no, sep_s, w = width)?,
                    }
                    line_no = line_no.wrapping_add(incr);
                } else {
                    out.write_all(blank_pad.as_bytes())?;
                }
                out.write_all(l)?;
                out.write_all(b"\n")
            })();
            if let Err(e) = r { return finish_w(Err(e), st); }
        }
    }
    finish_w(out.flush(), st)
}

// ========================================================================= fold

#[inline(never)]
pub fn fold(args: &[String], io: &Io, cwd: &Path) -> i32 {
    let mut width = 80usize;
    let mut spaces = false;
    let mut by_bytes = false;
    let mut files = Vec::new();
    let mut done = false;
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        if !done && a == "--" { done = true; }
        else if !done && a.starts_with('-') && a != "-" {
            if a == "--spaces" { spaces = true; }
            else if a == "--bytes" { by_bytes = true; }
            else if let Some(v) = a.strip_prefix("--width=") {
                match v.parse::<usize>() {
                    Ok(n) if n > 0 => width = n,
                    _ => { io.errf(format_args!("fold: invalid number of columns: '{}'\n", v)); return 1; }
                }
            } else if a == "--width" {
                i += 1;
                match args.get(i).and_then(|v| v.parse::<usize>().ok()) {
                    Some(n) if n > 0 => width = n,
                    _ => { io.err("fold: invalid number of columns\n"); return 1; }
                }
            } else if !a.starts_with("--") {
                let bs = a.as_bytes();
                let mut k = 1;
                while k < bs.len() {
                    match bs[k] {
                        b's' => spaces = true,
                        b'b' => by_bytes = true,
                        b'w' => {
                            let v = if k + 1 < bs.len() {
                                Some(&a[k + 1..])
                            } else {
                                i += 1;
                                args.get(i).map(|s| s.as_str())
                            };
                            match v.and_then(|s| s.parse::<usize>().ok()) {
                                Some(n) if n > 0 => width = n,
                                _ => {
                                    io.errf(format_args!("fold: invalid number of columns: '{}'\n", v.unwrap_or("")));
                                    return 1;
                                }
                            }
                            break;
                        }
                        c => { crate::applets::err_invalid_opt(io, "fold", c as char); return 1; }
                    }
                    k += 1;
                }
            } else {
                crate::applets::err_unrec_opt(io, "fold", a);
                return 1;
            }
        } else {
            files.push(a.to_string());
        }
        i += 1;
    }
    if files.is_empty() { files.push("-".into()); }
    let Some(mut out) = out_writer(io) else { return 1 };
    let mut st = 0;
    for f in &files {
        let data = match read_all_input(f, io, cwd, "fold") { Ok(d) => d, Err(()) => { st = 1; continue; } };
        let mut pos = 0;
        while pos < data.len() {
            let nl = data[pos..].iter().position(|&b| b == b'\n');
            let (line, has_nl, next) = match nl {
                Some(j) => (&data[pos..pos + j], true, pos + j + 1),
                None => (&data[pos..], false, data.len()),
            };
            pos = next;
            let mut cur = line;
            loop {
                if cur.len() <= width && by_bytes {
                    let _ = out.write_all(cur);
                    break;
                }
                let mut col = 0usize;
                let mut split_at = cur.len();
                let mut last_sp = None;
                for (idx, &b) in cur.iter().enumerate() {
                    let adv = if by_bytes { 1 } else if b == b'\t' { 8 - (col % 8) } else if b == 0x08 || b == b'\r' { 0 } else { 1 };
                    if col + adv > width && idx > 0 {
                        split_at = if spaces { last_sp.unwrap_or(idx) } else { idx };
                        break;
                    }
                    if !by_bytes && b == b'\r' { col = 0; }
                    else if !by_bytes && b == 0x08 { col = col.saturating_sub(1); }
                    else { col += adv; }
                    if b == b' ' || b == b'\t' { last_sp = Some(idx + 1); }
                }
                if let Err(e) = out.write_all(&cur[..split_at]) { return finish_w(Err(e), st); }
                if split_at >= cur.len() { break; }
                if let Err(e) = out.write_all(b"\n") { return finish_w(Err(e), st); }
                cur = &cur[split_at..];
            }
            if has_nl {
                if let Err(e) = out.write_all(b"\n") { return finish_w(Err(e), st); }
            }
        }
    }
    finish_w(out.flush(), st)
}

// ========================================================================= join

#[inline(never)]
pub fn join(args: &[String], io: &Io, cwd: &Path) -> i32 {
    let (mut f1, mut f2) = (1usize, 1usize);
    let mut delim: Option<u8> = None;
    let mut unpair1 = false;
    let mut unpair2 = false;
    let mut only_unpair = false;
    let mut empty_str = String::new();
    let mut icase = false;
    let mut header = false;
    let mut check_order = false;
    let mut fmt_spec: Option<String> = None;
    let mut files = Vec::new();
    let mut done = false;
    let mut i = 0;
    let parse_field_num = |v: &str| -> Result<usize, ()> {
        match v.parse::<usize>() {
            Ok(n) if n > 0 => Ok(n),
            _ => Err(()),
        }
    };
    let bad_field = |v: &str| io.errf(format_args!("join: invalid field number: '{}'\n", v));
    let bad_file = |v: &str| io.errf(format_args!("join: invalid file number: '{}'\n", v));
    while i < args.len() {
        let a = args[i].as_str();
        if !done && a == "--" { done = true; }
        else if !done && a.starts_with('-') && a != "-" {
            if a == "--header" { header = true; }
            else if a == "--ignore-case" || a == "-i" { icase = true; }
            else if a == "--check-order" { check_order = true; }
            else if a == "--nocheck-order" { check_order = false; }
            else if let Some((opt, val)) = ["-1", "-2", "-j"].into_iter().find_map(|p| a.strip_prefix(p).map(|v| (p, v))) {
                let v = if !val.is_empty() { val } else { i += 1; args.get(i).map(|s| s.as_str()).unwrap_or("") };
                match parse_field_num(v) {
                    Ok(n) => {
                        if opt != "-2" { f1 = n; }
                        if opt != "-1" { f2 = n; }
                    }
                    Err(()) => { bad_field(v); return 1; }
                }
            } else if a == "-t" { i += 1; delim = args.get(i).and_then(|v| v.as_bytes().first().copied()); }
            else if let Some(v) = a.strip_prefix("-t") { delim = v.as_bytes().first().copied(); }
            else if let Some((opt, val)) = ["-a", "-v"].into_iter().find_map(|p| a.strip_prefix(p).map(|v| (p, v))) {
                if opt == "-v" { only_unpair = true; }
                let v = if !val.is_empty() { val } else { i += 1; args.get(i).map(|s| s.as_str()).unwrap_or("") };
                match v {
                    "1" => unpair1 = true,
                    "2" => unpair2 = true,
                    _ => { bad_file(v); return 1; }
                }
            } else if a == "-e" { i += 1; if let Some(v) = args.get(i) { empty_str = v.clone(); } }
            else if let Some(v) = a.strip_prefix("-e") { empty_str = v.to_string(); }
            else if a == "-o" {
                i += 1;
                match args.get(i) {
                    Some(v) => fmt_spec = Some(v.clone()),
                    None => { io.err("join: option requires an argument -- 'o'\n"); return 1; }
                }
            } else if let Some(v) = a.strip_prefix("-o") { fmt_spec = Some(v.to_string()); }
            else { crate::applets::err_invalid_opt_str(io, "join", a); return 1; }
        } else {
            files.push(a.to_string());
        }
        i += 1;
    }
    if files.len() != 2 { io.err("join: requires two files\n"); return 1; }
    enum JoinFmt {
        Default,
        Auto,
        Cols(Vec<(u8, usize)>), // (0=key, 1=file1, 2=file2; 0-based col idx)
    }
    let parsed_fmt = match fmt_spec.as_deref() {
        None => JoinFmt::Default,
        Some("auto") => JoinFmt::Auto,
        Some(fs) => {
            let mut items = Vec::new();
            for item in fs.split(|c: char| c == ',' || c.is_ascii_whitespace()).filter(|x| !x.is_empty()) {
                if item == "0" {
                    items.push((0u8, 0usize));
                } else if let Some((fno, ci)) = item.split_once('.').and_then(|(f, c)| {
                    let fno = match f { "1" => 1u8, "2" => 2u8, _ => return None };
                    let ci = c.parse::<usize>().ok().filter(|&n| n > 0)?;
                    Some((fno, ci - 1))
                }) {
                    items.push((fno, ci));
                } else {
                    io.errf(format_args!("join: invalid field spec: '{}'\n", item));
                    return 1;
                }
            }
            if items.is_empty() {
                io.err("join: invalid field spec: ''\n");
                return 1;
            }
            JoinFmt::Cols(items)
        }
    };
    let d1 = match read_all_input(&files[0], io, cwd, "join") { Ok(d) => d, Err(()) => return 1 };
    let d2 = match read_all_input(&files[1], io, cwd, "join") { Ok(d) => d, Err(()) => return 1 };
    let split_fields = |l: &[u8]| -> Vec<String> {
        let s = String::from_utf8_lossy(l);
        match delim {
            Some(d) => s.split(d as char).map(String::from).collect(),
            None => s.split_whitespace().map(String::from).collect(),
        }
    };
    let rows1: Vec<Vec<String>> = split_records(&d1, b'\n').into_iter().map(split_fields).collect();
    let rows2: Vec<Vec<String>> = split_records(&d2, b'\n').into_iter().map(split_fields).collect();
    let osep = delim.map(|d| (d as char).to_string()).unwrap_or_else(|| " ".into());
    fn join_key(r: &[String], f: usize) -> &str {
        r.get(f.saturating_sub(1)).map(|s| s.as_str()).unwrap_or("")
    }
    let cmp_k = |a: &str, b: &str| if icase { a.to_ascii_lowercase().cmp(&b.to_ascii_lowercase()) } else { a.cmp(b) };
    let auto_cols: Option<Vec<(u8, usize)>> = if matches!(parsed_fmt, JoinFmt::Auto) {
        let nf1 = rows1.first().map_or(0, |r| r.len());
        let nf2 = rows2.first().map_or(0, |r| r.len());
        let mut cols = vec![(0u8, 0usize)];
        for idx in 0..nf1 {
            if idx + 1 != f1 { cols.push((1, idx)); }
        }
        for idx in 0..nf2 {
            if idx + 1 != f2 { cols.push((2, idx)); }
        }
        Some(cols)
    } else {
        None
    };

    let format_pair = |r1: Option<&[String]>, r2: Option<&[String]>, key: &str| -> String {
        let spec_cols = match &parsed_fmt {
            JoinFmt::Cols(c) => Some(c.as_slice()),
            JoinFmt::Auto => auto_cols.as_deref(),
            JoinFmt::Default => None,
        };
        if let Some(sc) = spec_cols {
            let mut cols = Vec::with_capacity(sc.len());
            for &(fno, ci) in sc {
                match fno {
                    0 => cols.push(key.to_string()),
                    1 => cols.push(r1.and_then(|r| r.get(ci)).cloned().unwrap_or_else(|| empty_str.clone())),
                    2 => cols.push(r2.and_then(|r| r.get(ci)).cloned().unwrap_or_else(|| empty_str.clone())),
                    _ => {}
                }
            }
            return cols.join(&osep);
        }
        let mut cols = vec![key.to_string()];
        if let Some(r) = r1 {
            for (idx, v) in r.iter().enumerate() {
                if idx + 1 != f1 { cols.push(v.clone()); }
            }
        }
        if let Some(r) = r2 {
            for (idx, v) in r.iter().enumerate() {
                if idx + 1 != f2 { cols.push(v.clone()); }
            }
        }
        cols.join(&osep)
    };

    let Some(mut out) = out_writer(io) else { return 1 };
    let (mut i, mut j) = (0usize, 0usize);
    if header && !rows1.is_empty() && !rows2.is_empty() {
        let line = format_pair(Some(&rows1[0]), Some(&rows2[0]), join_key(&rows1[0], f1));
        let _ = writeln!(out, "{}", line);
        i = 1; j = 1;
    }
    let mut prev1: Option<&str> = None;
    let mut prev2: Option<&str> = None;
    while i < rows1.len() && j < rows2.len() {
        let a = join_key(&rows1[i], f1);
        let b = join_key(&rows2[j], f2);
        if check_order {
            if prev1.is_some_and(|p| cmp_k(a, p) == Ordering::Less) {
                let _ = out.flush();
                io.errf(format_args!("join: {}:{} is not sorted\n", files[0], i + 1));
                return 1;
            }
            if prev2.is_some_and(|p| cmp_k(b, p) == Ordering::Less) {
                let _ = out.flush();
                io.errf(format_args!("join: {}:{} is not sorted\n", files[1], j + 1));
                return 1;
            }
        }
        match cmp_k(a, b) {
            Ordering::Less => {
                if unpair1 { let _ = writeln!(out, "{}", format_pair(Some(&rows1[i]), None, a)); }
                prev1 = Some(a);
                i += 1;
            }
            Ordering::Greater => {
                if unpair2 { let _ = writeln!(out, "{}", format_pair(None, Some(&rows2[j]), b)); }
                prev2 = Some(b);
                j += 1;
            }
            Ordering::Equal => {
                let mut i2 = i + 1;
                while i2 < rows1.len() && cmp_k(join_key(&rows1[i2], f1), a) == Ordering::Equal { i2 += 1; }
                let mut j2 = j + 1;
                while j2 < rows2.len() && cmp_k(join_key(&rows2[j2], f2), b) == Ordering::Equal { j2 += 1; }
                if !only_unpair {
                    for x in i..i2 {
                        for y in j..j2 {
                            let _ = writeln!(out, "{}", format_pair(Some(&rows1[x]), Some(&rows2[y]), a));
                        }
                    }
                }
                prev1 = Some(a);
                prev2 = Some(b);
                i = i2; j = j2;
            }
        }
    }
    while i < rows1.len() {
        let a = join_key(&rows1[i], f1);
        if check_order && prev1.is_some_and(|p| cmp_k(a, p) == Ordering::Less) {
            let _ = out.flush();
            io.errf(format_args!("join: {}:{} is not sorted\n", files[0], i + 1));
            return 1;
        }
        if unpair1 { let _ = writeln!(out, "{}", format_pair(Some(&rows1[i]), None, a)); }
        prev1 = Some(a);
        i += 1;
    }
    while j < rows2.len() {
        let b = join_key(&rows2[j], f2);
        if check_order && prev2.is_some_and(|p| cmp_k(b, p) == Ordering::Less) {
            let _ = out.flush();
            io.errf(format_args!("join: {}:{} is not sorted\n", files[1], j + 1));
            return 1;
        }
        if unpair2 { let _ = writeln!(out, "{}", format_pair(None, Some(&rows2[j]), b)); }
        prev2 = Some(b);
        j += 1;
    }
    finish_w(out.flush(), 0)
}

// ========================================================================= split

#[inline(never)]
pub fn split(args: &[String], io: &Io, cwd: &Path) -> i32 {
    let mut lines_per: Option<usize> = Some(1000);
    let mut bytes_per: Option<usize> = None;
    let mut numeric = false;
    let mut suf_len = 2usize;
    let mut add_suf = String::new();
    let mut pos_args = Vec::new();
    let mut done = false;
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        if !done && a == "--" { done = true; }
        else if !done && a.starts_with('-') && a != "-" {
            if a == "-d" || a == "--numeric-suffixes" { numeric = true; }
            else if let Some(v) = a.strip_prefix("--additional-suffix=") { add_suf = v.to_string(); }
            else if a == "-l" || a == "--lines" { i += 1; lines_per = args.get(i).and_then(|v| v.parse().ok()); bytes_per = None; }
            else if let Some(v) = a.strip_prefix("--lines=").or_else(|| a.strip_prefix("-l")) { lines_per = v.parse().ok(); bytes_per = None; }
            else if a == "-b" || a == "--bytes" { i += 1; bytes_per = args.get(i).and_then(|v| parse_size_u64(v)).map(|x| x as usize); lines_per = None; }
            else if let Some(v) = a.strip_prefix("--bytes=").or_else(|| a.strip_prefix("-b")) { bytes_per = parse_size_u64(v).map(|x| x as usize); lines_per = None; }
            else if a == "-a" || a == "--suffix-length" { i += 1; suf_len = args.get(i).and_then(|v| v.parse().ok()).unwrap_or(2); }
            else if let Some(v) = a.strip_prefix("--suffix-length=").or_else(|| a.strip_prefix("-a")) { suf_len = v.parse().unwrap_or(2); }
            else { crate::applets::err_invalid_opt_str(io, "split", a); return 1; }
        } else {
            pos_args.push(a.to_string());
        }
        i += 1;
    }
    let inp = pos_args.first().map(|s| s.as_str()).unwrap_or("-");
    let prefix = pos_args.get(1).map(|s| s.as_str()).unwrap_or("x");
    let data = match read_all_input(inp, io, cwd, "split") { Ok(d) => d, Err(()) => return 1 };
    let make_suf = |mut n: usize| -> String {
        let base = if numeric { 10 } else { 26 };
        let mut chars = vec![if numeric { '0' } else { 'a' }; suf_len];
        for idx in (0..suf_len).rev() {
            let d = n % base;
            n /= base;
            chars[idx] = ((if numeric { b'0' } else { b'a' }) + d as u8) as char;
        }
        chars.into_iter().collect()
    };
    let mut part = 0usize;
    let mut emit = |chunk: &[u8]| -> Result<(), i32> {
        let name = format!("{}{}{}", prefix, make_suf(part), add_suf);
        part += 1;
        let p = path::resolve(cwd, &name);
        if let Err(e) = std::fs::write(&p, chunk) {
            crate::applets::err_io(io, "split", &name, &e);
            return Err(1);
        }
        Ok(())
    };
    if let Some(bp) = bytes_per {
        if bp == 0 { io.err("split: invalid byte count\n"); return 1; }
        for ch in data.chunks(bp) {
            if let Err(c) = emit(ch) { return c; }
        }
    } else {
        let lp = lines_per.unwrap_or(1000).max(1);
        let mut start = 0;
        let mut cnt = 0;
        for (idx, &b) in data.iter().enumerate() {
            if b == b'\n' {
                cnt += 1;
                if cnt == lp {
                    if let Err(c) = emit(&data[start..=idx]) { return c; }
                    start = idx + 1;
                    cnt = 0;
                }
            }
        }
        if start < data.len() {
            if let Err(c) = emit(&data[start..]) { return c; }
        }
    }
    0
}

// ========================================================================= shuf

#[inline(never)]
pub fn shuf(args: &[String], io: &Io, cwd: &Path) -> i32 {
    let (mut echo_mode, mut repeat, mut zero) = (false, false, false);
    let mut range: Option<(i64, i64)> = None;
    let mut head_count: Option<usize> = None;
    let mut out_file: Option<String> = None;
    let mut rest = Vec::new();
    let mut done = false;
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        if !done && a == "--" { done = true; }
        else if !done && a.starts_with('-') && a != "-" {
            if a == "-e" || a == "--echo" { echo_mode = true; }
            else if a == "-r" || a == "--repeat" { repeat = true; }
            else if a == "-z" || a == "--zero-terminated" { zero = true; }
            else if a == "-n" || a == "--head-count" { i += 1; head_count = args.get(i).and_then(|v| v.parse().ok()); }
            else if let Some(v) = a.strip_prefix("--head-count=").or_else(|| a.strip_prefix("-n")) { head_count = v.parse().ok(); }
            else if a == "-i" || a == "--input-range" {
                i += 1;
                if let Some((lo, hi)) = args.get(i).and_then(|v| v.split_once('-')) {
                    if let (Ok(a), Ok(b)) = (lo.parse::<i64>(), hi.parse::<i64>()) { range = Some((a, b)); }
                }
            } else if let Some(v) = a.strip_prefix("--input-range=").or_else(|| a.strip_prefix("-i")) {
                if let Some((lo, hi)) = v.split_once('-') {
                    if let (Ok(a), Ok(b)) = (lo.parse::<i64>(), hi.parse::<i64>()) { range = Some((a, b)); }
                }
            } else if a == "-o" || a == "--output" { i += 1; out_file = args.get(i).cloned(); }
            else { crate::applets::err_invalid_opt_str(io, "shuf", a); return 1; }
        } else {
            rest.push(a.to_string());
        }
        i += 1;
    }
    let sep = if zero { 0u8 } else { b'\n' };
    let mut items: Vec<Vec<u8>> = if echo_mode {
        rest.into_iter().map(|s| s.into_bytes()).collect()
    } else if let Some((lo, hi)) = range {
        if hi < lo { Vec::new() } else { (lo..=hi).map(|n| n.to_string().into_bytes()).collect() }
    } else {
        let inp = rest.first().map(|s| s.as_str()).unwrap_or("-");
        let data = match read_all_input(inp, io, cwd, "shuf") { Ok(d) => d, Err(()) => return 1 };
        split_records(&data, sep).into_iter().map(|s| s.to_vec()).collect()
    };

    let mut st: u64 = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos() as u64
        ^ ((std::process::id() as u64) << 32) ^ 0x9e3779b97f4a7c15;
    let mut next_rand = || -> u64 {
        st ^= st << 13;
        st ^= st >> 7;
        st ^= st << 17;
        st
    };

    let mut out_bytes = Vec::new();
    if repeat {
        if items.is_empty() {
            if head_count == Some(0) { return 0; }
            io.err("shuf: no lines to repeat\n");
            return 1;
        }
        let lim = head_count.unwrap_or(items.len());
        for _ in 0..lim {
            let idx = (next_rand() as usize) % items.len();
            out_bytes.extend_from_slice(&items[idx]);
            out_bytes.push(sep);
        }
    } else {
        for idx in (1..items.len()).rev() {
            let j = (next_rand() as usize) % (idx + 1);
            items.swap(idx, j);
        }
        let lim = head_count.map_or(items.len(), |n| n.min(items.len()));
        for it in &items[..lim] {
            out_bytes.extend_from_slice(it);
            out_bytes.push(sep);
        }
    }

    if let Some(of) = out_file {
        let p = path::resolve(cwd, &of);
        if let Err(e) = std::fs::write(&p, &out_bytes) {
            crate::applets::err_io(io, "shuf", &of, &e);
            return 1;
        }
        return 0;
    }
    let Some(mut bw) = out_writer(io) else { return 1 };
    finish_w(bw.write_all(&out_bytes).and_then(|_| bw.flush()), 0)
}

// ========================================================================= base64

#[inline(never)]
pub fn base64(args: &[String], io: &Io, cwd: &Path) -> i32 {
    const ENC: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let (mut decode, mut ignore_garbage) = (false, false);
    let mut wrap = 76usize;
    let mut files = Vec::new();
    let mut done = false;
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        if !done && a == "--" { done = true; }
        else if !done && a.starts_with('-') && a != "-" {
            if a == "-d" || a == "-D" || a == "--decode" { decode = true; }
            else if a == "-i" || a == "--ignore-garbage" { ignore_garbage = true; }
            else if a == "-w" || a == "--wrap" { i += 1; wrap = args.get(i).and_then(|v| v.parse().ok()).unwrap_or(76); }
            else if let Some(v) = a.strip_prefix("--wrap=").or_else(|| a.strip_prefix("-w")) { wrap = v.parse().unwrap_or(76); }
            else if !a.starts_with("--") {
                for c in a[1..].chars() {
                    match c {
                        'd' | 'D' => decode = true,
                        'i' => ignore_garbage = true,
                        _ => { crate::applets::err_invalid_opt(io, "base64", c); return 1; }
                    }
                }
            } else { crate::applets::err_unrec_opt(io, "base64", a); return 1; }
        } else {
            files.push(a.to_string());
        }
        i += 1;
    }
    let inp = files.first().map(|s| s.as_str()).unwrap_or("-");
    if !decode {
        let mut rd = match open_reader(inp, io, cwd, "base64") {
            Ok(r) => r,
            Err(_) => return 1,
        };
        let mut out_fd = match io.fds[1].as_deref() { Some(f) => f, None => return 1 };
        let aligned_wrap = wrap > 0 && wrap % 4 == 0 && wrap <= 65536;
        let raw_line = if aligned_wrap { (wrap / 4) * 3 } else { 0 };
        let chunk_cap = if aligned_wrap {
            (180 * 1024 / raw_line).max(1) * raw_line
        } else {
            180 * 1024
        };
        let mut in_buf = vec![0u8; chunk_cap];
        let mut out_buf = if aligned_wrap {
            vec![0u8; (chunk_cap / raw_line) * (wrap + 1)]
        } else if wrap == 0 {
            vec![0u8; (chunk_cap / 3) * 4]
        } else {
            Vec::with_capacity((chunk_cap / 3) * 4 + (chunk_cap * 4) / (3 * wrap) + 4)
        };
        let enc_block = |src: &[u8], dst: &mut [u8]| -> usize {
            let mut pos = 0usize;
            let it = src.chunks_exact(3);
            let rem = it.remainder();
            for ch in it {
                let n = ((ch[0] as usize) << 16) | ((ch[1] as usize) << 8) | (ch[2] as usize);
                let d = &mut dst[pos..pos + 4];
                d[0] = ENC[(n >> 18) & 63];
                d[1] = ENC[(n >> 12) & 63];
                d[2] = ENC[(n >> 6) & 63];
                d[3] = ENC[n & 63];
                pos += 4;
            }
            if !rem.is_empty() {
                let b0 = rem[0] as usize;
                let b1 = if rem.len() > 1 { rem[1] as usize } else { 0 };
                let n = (b0 << 16) | (b1 << 8);
                let d = &mut dst[pos..pos + 4];
                d[0] = ENC[(n >> 18) & 63];
                d[1] = ENC[(n >> 12) & 63];
                d[2] = if rem.len() > 1 { ENC[(n >> 6) & 63] } else { b'=' };
                d[3] = b'=';
                pos += 4;
            }
            pos
        };
        let mut col = 0usize;
        let mut eof = false;
        while !eof {
            let mut filled = 0usize;
            while filled < in_buf.len() {
                match rd.read(&mut in_buf[filled..]) {
                    Ok(0) => { eof = true; break; }
                    Ok(n) => filled += n,
                    Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                    Err(e) => { crate::applets::err_io(io, "base64", inp, &e); return 1; }
                }
            }
            if filled == 0 { break; }
            let src = &in_buf[..filled];
            let written = if aligned_wrap || wrap == 0 {
                let step = if aligned_wrap { raw_line } else { src.len() };
                let mut pos = 0usize;
                for chunk in src.chunks(step) {
                    pos += enc_block(chunk, &mut out_buf[pos..]);
                    if aligned_wrap {
                        out_buf[pos] = b'\n';
                        pos += 1;
                    }
                }
                pos
            } else {
                out_buf.clear();
                let mut tmp = [0u8; 4];
                for ch in src.chunks(3) {
                    let k = enc_block(ch, &mut tmp);
                    for &b in &tmp[..k] {
                        out_buf.push(b);
                        col += 1;
                        if col == wrap {
                            out_buf.push(b'\n');
                            col = 0;
                        }
                    }
                }
                out_buf.len()
            };
            if let Err(e) = out_fd.write_all(&out_buf[..written]) {
                return finish_w(Err(e), 0);
            }
        }
        if !aligned_wrap && wrap > 0 && col > 0 {
            if let Err(e) = out_fd.write_all(b"\n") {
                return finish_w(Err(e), 0);
            }
        }
        return 0;
    }

    let data = match read_all_input(inp, io, cwd, "base64") { Ok(d) => d, Err(()) => return 1 };
    let Some(mut out) = out_writer(io) else { return 1 };

    let mut dec_tbl = [255u8; 256];
    for (idx, &c) in ENC.iter().enumerate() { dec_tbl[c as usize] = idx as u8; }
    let mut decoded = Vec::with_capacity(data.len() * 3 / 4);
    let mut q = [0u8; 4];
    let mut qlen = 0usize;
    let mut pad_need = 0u8;
    let mut invalid = false;
    for &b in &data {
        if b == b'\n' { continue; }
        if pad_need > 0 {
            if b == b'=' {
                pad_need -= 1;
                if pad_need == 0 { qlen = 0; }
                continue;
            }
            if ignore_garbage && dec_tbl[b as usize] >= 64 { continue; }
            invalid = true;
            break;
        }
        if b == b'=' {
            if qlen == 2 {
                pad_need = 1;
            } else if qlen == 3 {
                qlen = 0;
            } else {
                invalid = true;
                break;
            }
            continue;
        }
        let v = dec_tbl[b as usize];
        if v < 64 {
            q[qlen] = v;
            qlen += 1;
            match qlen {
                2 => decoded.push((q[0] << 2) | (q[1] >> 4)),
                3 => decoded.push((q[1] << 4) | (q[2] >> 2)),
                4 => { decoded.push((q[2] << 6) | q[3]); qlen = 0; }
                _ => {}
            }
        } else if !ignore_garbage {
            invalid = true;
            break;
        }
    }
    if qlen != 0 || pad_need != 0 {
        invalid = true;
    }
    let wr = out.write_all(&decoded).and_then(|_| out.flush());
    if invalid {
        io.err("base64: invalid input\n");
        return finish_w(wr, 1);
    }
    finish_w(wr, 0)
}

// ========================================================================= od

#[inline(never)]
pub fn od(args: &[String], io: &Io, cwd: &Path) -> i32 {
    let mut addr_radix = 'o'; // o, d, x, n
    let mut fmts: Vec<(char, usize)> = Vec::new(); // (type: c, a, x, o, u, d; size bytes)
    let mut limit: Option<usize> = None;
    let mut skip: usize = 0;
    let mut width: usize = 16;
    let mut verbose = false;
    let mut files = Vec::new();
    let mut done = false;
    let mut i = 0;
    let parse_type = |s: &str, fmts: &mut Vec<(char, usize)>| {
        let cs: Vec<char> = s.chars().collect();
        let mut k = 0;
        while k < cs.len() {
            let t = cs[k];
            k += 1;
            let mut sz = match t {
                'c' | 'a' => 1,
                _ => 4,
            };
            if k < cs.len() && cs[k].is_ascii_digit() {
                let st = k;
                while k < cs.len() && cs[k].is_ascii_digit() { k += 1; }
                sz = cs[st..k].iter().collect::<String>().parse().unwrap_or(sz);
            } else if k < cs.len() && matches!(cs[k], 'C' | 'S' | 'I' | 'L') {
                sz = match cs[k] { 'C' => 1, 'S' => 2, 'I' => 4, _ => 8 };
                k += 1;
            }
            fmts.push((t, sz));
        }
    };
    while i < args.len() {
        let a = args[i].as_str();
        if !done && a == "--" { done = true; }
        else if !done && a.starts_with('-') && a != "-" {
            if a == "-v" || a == "--output-duplicates" { verbose = true; }
            else if a == "-c" { fmts.push(('c', 1)); }
            else if a == "-b" { fmts.push(('o', 1)); }
            else if a == "-x" { fmts.push(('x', 2)); }
            else if a == "-o" { fmts.push(('o', 2)); }
            else if a == "-d" { fmts.push(('u', 2)); }
            else if a == "-s" { fmts.push(('d', 2)); }
            else if a == "-i" { fmts.push(('d', 4)); }
            else if a == "-a" { fmts.push(('a', 1)); }
            else if let Some(v) = if a == "-A" || a == "--address-radix" { i += 1; Some(args.get(i).map(|s| s.as_str()).unwrap_or("")) } else { a.strip_prefix("--address-radix=").or_else(|| a.strip_prefix("-A")) } {
                match if v.len() == 1 { v.chars().next() } else { None } {
                    Some(c @ ('d' | 'o' | 'x' | 'n')) => addr_radix = c,
                    _ => { io.errf(format_args!("od: invalid output address radix '{}'\n", v)); return 1; }
                }
            } else if a == "-t" || a == "--format" {
                i += 1;
                match args.get(i) {
                    Some(v) => parse_type(v, &mut fmts),
                    None => { io.err("od: option requires an argument -- 't'\n"); return 1; }
                }
            } else if let Some(v) = a.strip_prefix("--format=").or_else(|| a.strip_prefix("-t")) {
                parse_type(v, &mut fmts);
            } else if let Some(v) = if a == "-N" || a == "--read-bytes" { i += 1; Some(args.get(i).map(|s| s.as_str()).unwrap_or("")) } else { a.strip_prefix("--read-bytes=").or_else(|| a.strip_prefix("-N")) } {
                match parse_size_u64(v) {
                    Some(x) => limit = Some(x as usize),
                    None => { io.errf(format_args!("od: invalid -N argument '{}'\n", v)); return 1; }
                }
            } else if let Some(v) = if a == "-j" || a == "--skip-bytes" { i += 1; Some(args.get(i).map(|s| s.as_str()).unwrap_or("")) } else { a.strip_prefix("--skip-bytes=").or_else(|| a.strip_prefix("-j")) } {
                match parse_size_u64(v) {
                    Some(x) => skip = x as usize,
                    None => { io.errf(format_args!("od: invalid -j argument '{}'\n", v)); return 1; }
                }
            } else if a == "--width" || a == "-w" {
                width = 32;
            } else if let Some(v) = a.strip_prefix("--width=").or_else(|| a.strip_prefix("-w")) {
                match v.parse::<usize>() {
                    Ok(n) if n > 0 => width = n,
                    _ => { io.errf(format_args!("od: invalid width '{}'\n", v)); return 1; }
                }
            } else if !a.starts_with("--") {
                for c in a[1..].chars() {
                    match c {
                        'c' => fmts.push(('c', 1)),
                        'b' => fmts.push(('o', 1)),
                        'x' => fmts.push(('x', 2)),
                        'o' => fmts.push(('o', 2)),
                        'd' => fmts.push(('u', 2)),
                        's' => fmts.push(('d', 2)),
                        'i' => fmts.push(('d', 4)),
                        'a' => fmts.push(('a', 1)),
                        'v' => verbose = true,
                        _ => { crate::applets::err_invalid_opt(io, "od", c); return 1; }
                    }
                }
            } else {
                crate::applets::err_unrec_opt(io, "od", a);
                return 1;
            }
        } else {
            files.push(a.to_string());
        }
        i += 1;
    }
    if fmts.is_empty() { fmts.push(('o', 2)); }
    if files.is_empty() { files.push("-".into()); }

    // Stream only up to skip + limit bytes (important for /dev/zero!)
    let mut data = Vec::new();
    let need = limit.map(|l| skip.saturating_add(l));
    for f in &files {
        let mut rd = match open_reader(f, io, cwd, "od") { Ok(r) => r, Err(_) => return 1 };
        let mut buf = [0u8; 8192];
        loop {
            let want = match need {
                Some(n) if data.len() >= n => break,
                Some(n) => (n - data.len()).min(buf.len()),
                None => buf.len(),
            };
            match rd.read(&mut buf[..want]) {
                Ok(0) => break,
                Ok(n) => data.extend_from_slice(&buf[..n]),
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        }
        if need.is_some_and(|n| data.len() >= n) { break; }
    }
    if skip > data.len() {
        io.err("od: cannot skip past end of combined input\n");
        return 1;
    }
    let slice = &data[skip..];
    let slice = match limit { Some(l) => &slice[..l.min(slice.len())], None => slice };

    use std::fmt::Write as _;
    let write_addr = |out: &mut String, off: usize| match addr_radix {
        'n' => {}
        'd' => { let _ = write!(out, "{:07}", off); }
        'x' => { let _ = write!(out, "{:06x}", off); }
        _ => { let _ = write!(out, "{:07o}", off); }
    };
    let addr_pad = match addr_radix { 'n' => "", 'x' => "      ", _ => "       " };

    let mut out = String::new();
    let mut prev_chunk: Option<&[u8]> = None;
    let mut starred = false;
    let mut off = 0usize;
    while off < slice.len() {
        let end = (off + width).min(slice.len());
        let chunk = &slice[off..end];
        if !verbose && prev_chunk == Some(chunk) && chunk.len() == width {
            if !starred {
                out.push_str("*\n");
                starred = true;
            }
            off = end;
            continue;
        }
        starred = false;
        prev_chunk = Some(chunk);
        for (fi, &(ft, sz)) in fmts.iter().enumerate() {
            if fi == 0 {
                write_addr(&mut out, skip + off);
            } else {
                out.push_str(addr_pad);
            }
            let step = sz.max(1);
            let mut k = 0;
            while k < chunk.len() {
                let part = &chunk[k..(k + step).min(chunk.len())];
                let mut v = 0u64;
                for (bi, &b) in part.iter().enumerate() { v |= (b as u64) << (bi * 8); }
                match ft {
                    'c' => match part[0] {
                        0 => out.push_str("  \\0"),
                        0x07 => out.push_str("  \\a"),
                        0x08 => out.push_str("  \\b"),
                        0x09 => out.push_str("  \\t"),
                        0x0a => out.push_str("  \\n"),
                        0x0b => out.push_str("  \\v"),
                        0x0c => out.push_str("  \\f"),
                        0x0d => out.push_str("  \\r"),
                        0x20..=0x7e => { out.push_str("   "); out.push(part[0] as char); }
                        b => { let _ = write!(out, " {:03o}", b); }
                    },
                    'x' => { let _ = write!(out, " {:0w$x}", v, w = step * 2); }
                    'o' => { let w = match step { 1 => 3, 2 => 6, 4 => 11, _ => 22 }; let _ = write!(out, " {:0w$o}", v, w = w); }
                    'u' => { let w = match step { 1 => 3, 2 => 5, 4 => 10, _ => 20 }; let _ = write!(out, " {:w$}", v, w = w); }
                    'd' => {
                        let sv = match step { 1 => v as i8 as i64, 2 => v as i16 as i64, 4 => v as i32 as i64, _ => v as i64 };
                        let w = match step { 1 => 4, 2 => 6, 4 => 11, _ => 20 };
                        let _ = write!(out, " {:w$}", sv, w = w);
                    }
                    _ => { let _ = write!(out, " {:02x}", part[0]); }
                }
                k += step;
            }
            out.push('\n');
        }
        off = end;
    }
    if addr_radix != 'n' {
        write_addr(&mut out, skip + slice.len());
        out.push('\n');
    }
    if io.out(&out) { 0 } else { SIGPIPE }
}

// ========================================================================= seq

fn dec_places(s: &str) -> usize {
    match s.split_once('.') {
        Some((_, f)) => f.bytes().take_while(|b| b.is_ascii_digit()).count(),
        None => 0,
    }
}

#[inline(never)]
pub fn seq(args: &[String], io: &Io) -> i32 {
    let mut sep = "\n".to_string();
    let mut equal_w = false;
    let mut fmt_str: Option<String> = None;
    let mut nums = Vec::new();
    let mut i = 0;
    let mut done = false;
    while i < args.len() {
        let a = args[i].as_str();
        if !done && a == "--" { done = true; }
        else if !done && (a == "-w" || a == "--equal-width") { equal_w = true; }
        else if !done && (a == "-s" || a == "--separator") { i += 1; if let Some(v) = args.get(i) { sep = v.clone(); } }
        else if !done && a.starts_with("--separator=") { sep = a[12..].to_string(); }
        else if !done && a.starts_with("-s") && a.len() > 2 { sep = a[2..].to_string(); }
        else if !done && (a == "-f" || a == "--format") { i += 1; fmt_str = args.get(i).cloned(); }
        else if !done && a.starts_with("--format=") { fmt_str = Some(a[9..].to_string()); }
        else { nums.push(a.to_string()); }
        i += 1;
    }
    if nums.is_empty() || nums.len() > 3 {
        io.err("seq: invalid number of operands\n");
        return 1;
    }
    let (s_first, s_step, s_last) = match nums.len() {
        1 => ("1", "1", nums[0].as_str()),
        2 => (nums[0].as_str(), "1", nums[1].as_str()),
        _ => (nums[0].as_str(), nums[1].as_str(), nums[2].as_str()),
    };

    let Some(mut out) = out_writer(io) else { return 1 };

    // Fast integer path
    if fmt_str.is_none() && !s_first.contains('.') && !s_step.contains('.') && !s_last.contains('.')
        && !s_first.contains(['e', 'E']) && !s_step.contains(['e', 'E']) && !s_last.contains(['e', 'E'])
    {
        let (first, step, last) = match (s_first.parse::<i64>(), s_step.parse::<i64>(), s_last.parse::<i64>()) {
            (Ok(a), Ok(b), Ok(c)) => (a, b, c),
            _ => { io.err("seq: invalid floating point argument\n"); return 1; }
        };
        if step == 0 {
            io.err("seq: invalid Zero increment value: '0'\n");
            return 1;
        }
        let width = if equal_w {
            let wf = format!("{}", first).len();
            let last_hit = if (step > 0 && first <= last) || (step < 0 && first >= last) {
                first + ((last - first) / step) * step
            } else {
                first
            };
            wf.max(format!("{}", last_hit).len())
        } else {
            0
        };
        let mut cur = first;
        let mut first_out = true;
        let mut buf = [0u8; 24];
        let r = (|| -> std::io::Result<()> {
            if !equal_w && sep == "\n" && step > 0 {
                let mut batch = [0u8; 4096];
                let mut bpos = 0usize;
                while cur <= last {
                    let s = fmt_i64(&mut buf, cur);
                    if bpos + s.len() + 1 > batch.len() {
                        out.write_all(&batch[..bpos])?;
                        bpos = 0;
                    }
                    batch[bpos..bpos + s.len()].copy_from_slice(s);
                    bpos += s.len();
                    batch[bpos] = b'\n';
                    bpos += 1;
                    cur = match cur.checked_add(step) { Some(n) => n, None => break };
                }
                if bpos > 0 { out.write_all(&batch[..bpos])?; }
                return out.flush();
            }
            while (step > 0 && cur <= last) || (step < 0 && cur >= last) {
                if !first_out { out.write_all(sep.as_bytes())?; }
                first_out = false;
                if equal_w {
                    write!(out, "{:0w$}", cur, w = width)?;
                } else {
                    out.write_all(fmt_i64(&mut buf, cur))?;
                }
                cur = match cur.checked_add(step) { Some(n) => n, None => break };
            }
            if !first_out { out.write_all(b"\n")?; }
            out.flush()
        })();
        return finish_w(r, 0);
    }

    // Float path
    let (first, step, last) = match (s_first.parse::<f64>(), s_step.parse::<f64>(), s_last.parse::<f64>()) {
        (Ok(a), Ok(b), Ok(c)) if a.is_finite() && b.is_finite() && c.is_finite() => (a, b, c),
        _ => { io.err("seq: invalid floating point argument\n"); return 1; }
    };
    if step == 0.0 {
        io.err("seq: invalid Zero increment value\n");
        return 1;
    }
    let prec = dec_places(s_first).max(dec_places(s_step));
    let width = if equal_w {
        format!("{:.p$}", first, p = prec).len().max(format!("{:.p$}", last, p = prec).len())
    } else {
        0
    };
    let eps = step.abs() * 1e-9;
    let mut k = 0i64;
    let mut first_out = true;
    let r = (|| -> std::io::Result<()> {
        loop {
            let v = first + (k as f64) * step;
            if (step > 0.0 && v > last + eps) || (step < 0.0 && v < last - eps) {
                break;
            }
            if !first_out { out.write_all(sep.as_bytes())?; }
            first_out = false;
            if let Some(ref f) = fmt_str {
                // Minimal printf %f/%g/%e support
                let rendered = format_seq_f(f, v);
                out.write_all(rendered.as_bytes())?;
            } else if equal_w {
                write!(out, "{:0w$.p$}", v, w = width, p = prec)?;
            } else {
                write!(out, "{:.p$}", v, p = prec)?;
            }
            k += 1;
            if k > 100_000_000 { break; }
            // the step is below the precision of the numbers (`seq 1e18 1e18`, `seq 1e17 1 2e17`):
            // the next value would print the same again, for ever
            if first + (k as f64) * step == v { break; }
        }
        if !first_out { out.write_all(b"\n")?; }
        out.flush()
    })();
    finish_w(r, 0)
}

fn format_seq_f(fmt: &str, v: f64) -> String {
    let mut out = String::new();
    let cs: Vec<char> = fmt.chars().collect();
    let mut i = 0;
    while i < cs.len() {
        if cs[i] == '%' && i + 1 < cs.len() {
            if cs[i + 1] == '%' { out.push('%'); i += 2; continue; }
            let mut j = i + 1;
            let mut zero = false;
            while j < cs.len() && matches!(cs[j], '-' | '+' | ' ' | '#' | '0') {
                if cs[j] == '0' { zero = true; }
                j += 1;
            }
            let ws = j;
            while j < cs.len() && cs[j].is_ascii_digit() { j += 1; }
            let width: usize = cs[ws..j].iter().collect::<String>().parse().unwrap_or(0);
            let mut prec: Option<usize> = None;
            if j < cs.len() && cs[j] == '.' {
                j += 1;
                let ps = j;
                while j < cs.len() && cs[j].is_ascii_digit() { j += 1; }
                prec = Some(cs[ps..j].iter().collect::<String>().parse().unwrap_or(0));
            }
            if j < cs.len() {
                let spec = cs[j];
                let s = match spec {
                    'f' | 'F' => format!("{:.p$}", v, p = prec.unwrap_or(6)),
                    'e' => format!("{:.p$e}", v, p = prec.unwrap_or(6)),
                    'E' => format!("{:.p$E}", v, p = prec.unwrap_or(6)),
                    _ => format!("{}", v),
                };
                if width > s.len() {
                    let pad = if zero { '0' } else { ' ' };
                    for _ in 0..(width - s.len()) { out.push(pad); }
                }
                out.push_str(&s);
                i = j + 1;
                continue;
            }
        }
        out.push(cs[i]);
        i += 1;
    }
    out
}

fn fmt_i64(buf: &mut [u8; 24], v: i64) -> &[u8] {
    let neg = v < 0;
    let mut u = v.unsigned_abs();
    let mut p = buf.len();
    loop {
        p -= 1;
        buf[p] = b'0' + (u % 10) as u8;
        u /= 10;
        if u == 0 { break; }
    }
    if neg { p -= 1; buf[p] = b'-'; }
    &buf[p..]
}

// ========================================================================= expr

struct ExprParser<'a> {
    toks: &'a [String],
    pos: usize,
}

impl<'a> ExprParser<'a> {
    fn peek(&self) -> Option<&str> { self.toks.get(self.pos).map(|s| s.as_str()) }
    fn next(&mut self) -> Option<&str> {
        let r = self.toks.get(self.pos).map(|s| s.as_str());
        if r.is_some() { self.pos += 1; }
        r
    }
    fn is_truthy(s: &str) -> bool { !s.is_empty() && s != "0" && s != "-0" }
    fn as_int(s: &str) -> Option<i64> { s.parse::<i64>().ok() }

    fn parse_or(&mut self) -> Result<String, String> {
        let mut l = self.parse_and()?;
        while self.peek() == Some("|") {
            self.next();
            let r = self.parse_and()?;
            if !Self::is_truthy(&l) {
                l = if Self::is_truthy(&r) { r } else { "0".into() };
            }
        }
        Ok(l)
    }
    fn parse_and(&mut self) -> Result<String, String> {
        let mut l = self.parse_cmp()?;
        while self.peek() == Some("&") {
            self.next();
            let r = self.parse_cmp()?;
            if !Self::is_truthy(&l) || !Self::is_truthy(&r) { l = "0".into(); }
        }
        Ok(l)
    }
    fn parse_cmp(&mut self) -> Result<String, String> {
        let mut l = self.parse_add()?;
        while let Some(op @ ("=" | "==" | "!=" | "<" | "<=" | ">" | ">=")) = self.peek().map(|s| s) {
            let op = op.to_string();
            self.next();
            let r = self.parse_add()?;
            let ord = match (Self::as_int(&l), Self::as_int(&r)) {
                (Some(a), Some(b)) => a.cmp(&b),
                _ => l.cmp(&r),
            };
            let ok = match op.as_str() {
                "=" | "==" => ord == Ordering::Equal,
                "!=" => ord != Ordering::Equal,
                "<" => ord == Ordering::Less,
                "<=" => ord != Ordering::Greater,
                ">" => ord == Ordering::Greater,
                ">=" => ord != Ordering::Less,
                _ => false,
            };
            l = if ok { "1".into() } else { "0".into() };
        }
        Ok(l)
    }
    fn parse_add(&mut self) -> Result<String, String> {
        let mut l = self.parse_mul()?;
        while let Some(op @ ("+" | "-")) = self.peek() {
            let op = op.to_string();
            self.next();
            let r = self.parse_mul()?;
            let a = Self::as_int(&l).ok_or("non-integer argument")?;
            let b = Self::as_int(&r).ok_or("non-integer argument")?;
            let res = if op == "+" { a.wrapping_add(b) } else { a.wrapping_sub(b) };
            l = res.to_string();
        }
        Ok(l)
    }
    fn parse_mul(&mut self) -> Result<String, String> {
        let mut l = self.parse_colon()?;
        while let Some(op @ ("*" | "/" | "%")) = self.peek() {
            let op = op.to_string();
            self.next();
            let r = self.parse_colon()?;
            let a = Self::as_int(&l).ok_or("non-integer argument")?;
            let b = Self::as_int(&r).ok_or("non-integer argument")?;
            let res = match op.as_str() {
                "*" => a.wrapping_mul(b),
                "/" => { if b == 0 { return Err("division by zero".into()); } a / b }
                _ => { if b == 0 { return Err("division by zero".into()); } a % b }
            };
            l = res.to_string();
        }
        Ok(l)
    }
    fn parse_colon(&mut self) -> Result<String, String> {
        let mut l = self.parse_prim()?;
        while self.peek() == Some(":") {
            self.next();
            let pat = self.parse_prim()?;
            l = expr_match(&l, &pat)?;
        }
        Ok(l)
    }
    fn parse_prim(&mut self) -> Result<String, String> {
        let t = self.next().ok_or("syntax error: missing argument")?.to_string();
        match t.as_str() {
            "(" => {
                let v = self.parse_or()?;
                if self.next() != Some(")") { return Err("syntax error: expected ')'".into()); }
                Ok(v)
            }
            "+" => self.next().map(|s| s.to_string()).ok_or_else(|| "syntax error".into()),
            "length" => {
                let s = self.parse_prim()?;
                Ok(s.chars().count().to_string())
            }
            "match" => {
                let s = self.parse_prim()?;
                let p = self.parse_prim()?;
                expr_match(&s, &p)
            }
            "substr" => {
                let s = self.parse_prim()?;
                let pos = Self::as_int(&self.parse_prim()?).ok_or("non-integer argument")?;
                let len = Self::as_int(&self.parse_prim()?).ok_or("non-integer argument")?;
                if pos <= 0 || len <= 0 { return Ok(String::new()); }
                Ok(s.chars().skip((pos - 1) as usize).take(len as usize).collect())
            }
            "index" => {
                let s = self.parse_prim()?;
                let chars = self.parse_prim()?;
                for (idx, c) in s.chars().enumerate() {
                    if chars.contains(c) { return Ok((idx + 1).to_string()); }
                }
                Ok("0".into())
            }
            _ => Ok(t),
        }
    }
}

fn expr_match(s: &str, pat: &str) -> Result<String, String> {
    let ere = bre_to_ere(pat);
    let anchored = format!("^(?:{})", ere_to_rust(&ere));
    let re = regex::Regex::new(&anchored).map_err(|e| e.to_string())?;
    let has_group = re.captures_len() > 1;
    if let Some(caps) = re.captures(s) {
        if has_group {
            Ok(caps.get(1).map(|m| m.as_str().to_string()).unwrap_or_default())
        } else {
            Ok(caps.get(0).map(|m| m.as_str().chars().count()).unwrap_or(0).to_string())
        }
    } else if has_group {
        Ok(String::new())
    } else {
        Ok("0".into())
    }
}

#[inline(never)]
pub fn expr(args: &[String], io: &Io) -> i32 {
    let toks = if args.first().map(|s| s.as_str()) == Some("--") { &args[1..] } else { args };
    if toks.is_empty() {
        io.err("expr: missing operand\n");
        return 2;
    }
    let mut p = ExprParser { toks, pos: 0 };
    match p.parse_or() {
        Ok(val) => {
            if p.pos < p.toks.len() {
                io.errf(format_args!("expr: syntax error: unexpected argument '{}'\n", p.toks[p.pos]));
                return 2;
            }
            io.outf(format_args!("{}\n", val));
            if ExprParser::is_truthy(&val) { 0 } else { 1 }
        }
        Err(e) => {
            io.errf(format_args!("expr: {}\n", e));
            2
        }
    }
}

// ========================================================================= basename / dirname / yes

pub fn basename(args: &[String], io: &Io) -> i32 {
    let (mut multi, mut zero) = (false, false);
    let mut suffix: Option<String> = None;
    let mut ops = Vec::new();
    let mut done = false;
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        if !done && a == "--" { done = true; }
        else if !done && a.starts_with('-') && a.len() > 1 {
            if a == "-a" || a == "--multiple" { multi = true; }
            else if a == "-z" || a == "--zero" { zero = true; }
            else if a == "-s" || a == "--suffix" { i += 1; suffix = args.get(i).cloned(); multi = true; }
            else if let Some(v) = a.strip_prefix("--suffix=").or_else(|| a.strip_prefix("-s")) { suffix = Some(v.to_string()); multi = true; }
            else if !a.starts_with("--") {
                for c in a[1..].chars() {
                    match c {
                        'a' => multi = true,
                        'z' => zero = true,
                        _ => { crate::applets::err_invalid_opt(io, "basename", c); return 1; }
                    }
                }
            } else {
                crate::applets::err_unrec_opt(io, "basename", a);
                return 1;
            }
        } else {
            ops.push(a.to_string());
        }
        i += 1;
    }
    if ops.is_empty() {
        io.err("basename: missing operand\n");
        return 1;
    }
    if !multi && ops.len() == 2 {
        suffix = Some(ops.pop().unwrap());
    }
    let sep = if zero { '\0' } else { '\n' };
    let mut out = String::new();
    for s in ops {
        let norm = if path::IS_WIN { s.replace('\\', "/") } else { s };
        let mut b = if norm.is_empty() {
            String::new()
        } else {
            let t = norm.trim_end_matches('/');
            if t.is_empty() { "/".to_string() } else { t.rsplit('/').next().unwrap_or(t).to_string() }
        };
        if let Some(ref suf) = suffix {
            if !suf.is_empty() && b.len() > suf.len() && b.ends_with(suf.as_str()) {
                b.truncate(b.len() - suf.len());
            }
        }
        out.push_str(&b);
        out.push(sep);
    }
    if io.out(&out) { 0 } else { SIGPIPE }
}

pub fn dirname(args: &[String], io: &Io) -> i32 {
    let mut zero = false;
    let mut ops = Vec::new();
    let mut done = false;
    for a in args {
        if !done && a == "--" { done = true; }
        else if !done && (a == "-z" || a == "--zero") { zero = true; }
        else if !done && a.starts_with('-') && a.len() > 1 {
            crate::applets::err_invalid_opt_str(io, "dirname", a);
            return 1;
        } else {
            ops.push(a.clone());
        }
    }
    if ops.is_empty() {
        io.err("dirname: missing operand\n");
        return 1;
    }
    let sep = if zero { '\0' } else { '\n' };
    let mut out = String::new();
    for s in ops {
        let norm = if path::IS_WIN { s.replace('\\', "/") } else { s };
        out.push_str(&crate::fast::dirname_of(&norm));
        out.push(sep);
    }
    if io.out(&out) { 0 } else { SIGPIPE }
}

pub fn yes(args: &[String], io: &Io) -> i32 {
    let mut start = 0;
    if let Some(first) = args.first() {
        if first == "--" {
            start = 1;
        } else if first.starts_with('-') && first.len() > 1 {
            crate::applets::err_invalid_opt_str(io, "yes", first);
            return 1;
        }
    }
    let rest = &args[start..];
    let line = if rest.is_empty() { "y".to_string() } else { rest.join(" ") };
    let mut chunk = Vec::with_capacity(16 * 1024);
    while chunk.len() < 8 * 1024 {
        chunk.extend_from_slice(line.as_bytes());
        chunk.push(b'\n');
    }
    let mut f = match io.fds[1].as_deref() { Some(f) => f, None => return 1 };
    loop {
        if let Err(e) = f.write_all(&chunk) {
            return if is_broken(&e) { SIGPIPE } else { 1 };
        }
    }
}
