//! Self-written `md5sum` / `sha256sum` (GNU output format, `-c` check mode).
//! Replaces the uutils versions, which pull in a large checksum framework (dozens of CRC
//! tables, BLAKE2/3, SHA-3, SM3) that flash-sh never uses.
use crate::shell::Io;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy)]
pub enum Algo {
    Md5,
    Sha256,
}

impl Algo {
    fn name(self) -> &'static str {
        match self {
            Algo::Md5 => "md5sum",
            Algo::Sha256 => "sha256sum",
        }
    }
    fn hex_len(self) -> usize {
        match self {
            Algo::Md5 => 32,
            Algo::Sha256 => 64,
        }
    }
}

fn hex(b: &[u8]) -> String {
    const H: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(b.len() * 2);
    for &x in b {
        s.push(H[(x >> 4) as usize] as char);
        s.push(H[(x & 15) as usize] as char);
    }
    s
}

#[inline(never)]
fn digest(algo: Algo, r: &mut dyn Read) -> std::io::Result<String> {
    use md5::Digest;
    let mut buf = vec![0u8; 256 * 1024];
    match algo {
        Algo::Md5 => {
            let mut h = md5::Md5::new();
            loop {
                let n = r.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                h.update(&buf[..n]);
            }
            Ok(hex(&h.finalize()))
        }
        Algo::Sha256 => {
            let mut h = sha2::Sha256::new();
            loop {
                let n = r.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                h.update(&buf[..n]);
            }
            Ok(hex(&h.finalize()))
        }
    }
}

fn input_fd(p: &str) -> Option<usize> {
    if p == "-" { Some(0) } else { crate::shell::dev_std_fd(p) }
}

struct Ctx<'a> {
    io: &'a Io,
    cwd: PathBuf,
    algo: Algo,
}

impl Ctx<'_> {
    #[inline(never)]
    fn errf(&self, args: std::fmt::Arguments<'_>) {
        self.io.errf(format_args!("{}: {}\n", self.algo.name(), args));
    }
    fn hash_operand_kind(&self, name: &str) -> Result<String, (bool, String)> {
        if let Some(fd) = input_fd(name) {
            return match self.io.get_fd(fd).map(AsRef::as_ref) {
                Some(f) => {
                    let mut f = f;
                    digest(self.algo, &mut f).map_err(|e| (false, crate::shell::io_err_text(&e)))
                }
                None => Err((false, "Bad file descriptor".into())),
            };
        }
        let p = crate::path::resolve(&self.cwd, name);
        if Path::new(&p).is_dir() {
            return Err((false, "Is a directory".into()));
        }
        let mut f = std::fs::File::open(&p)
            .map_err(|e| (e.kind() == std::io::ErrorKind::NotFound, crate::shell::io_err_text(&e)))?;
        digest(self.algo, &mut f).map_err(|e| (false, crate::shell::io_err_text(&e)))
    }
    fn hash_operand(&self, name: &str) -> Result<String, String> {
        self.hash_operand_kind(name).map_err(|(_, e)| e)
    }
}

fn needs_escape(s: &str) -> bool {
    s.bytes().any(|b| matches!(b, b'\\' | b'\n' | b'\r'))
}

fn escape_name(s: &str, lead_slash: bool) -> String {
    let mut out = String::with_capacity(s.len() + 4);
    if lead_slash {
        out.push('\\');
    }
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            _ => out.push(c),
        }
    }
    out
}

fn unescape_name(s: &str) -> Option<String> {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next()? {
                '\\' => out.push('\\'),
                'n' => out.push('\n'),
                'r' => out.push('\r'),
                _ => return None,
            }
        } else {
            out.push(c);
        }
    }
    Some(out)
}

#[inline(never)]
pub fn run(algo: Algo, args: Vec<String>, io: &Io, cwd: PathBuf) -> i32 {
    let ctx = Ctx { io, cwd, algo };
    match run_checked(&ctx, &args) {
        Ok(code) => code,
        Err(e) if e.kind() == std::io::ErrorKind::BrokenPipe => 141,
        Err(e) => {
            ctx.errf(format_args!("write error: {}", crate::shell::io_err_text(&e)));
            1
        }
    }
}

fn run_checked(ctx: &Ctx<'_>, args: &[String]) -> std::io::Result<i32> {
    let (io, algo) = (ctx.io, ctx.algo);
    let (mut check, mut quiet, mut status, mut binary, mut binary_set, mut tag, mut zero) =
        (false, false, false, false, false, false, false);
    let (mut warn, mut strict, mut ignore_missing) = (false, false, false);
    let mut files = vec![];
    let mut opts_done = false;
    for a in args {
        if opts_done || !a.starts_with('-') || a == "-" {
            files.push(a.clone());
            continue;
        }
        const LONG_OPTS: &[&str] = &[
            "--check", "--quiet", "--status", "--binary", "--text", "--tag",
            "--zero", "--warn", "--strict", "--ignore-missing",
        ];
        let opt = match super::text::match_long_opt(a, LONG_OPTS) {
            Some((name, None)) => name,
            _ => a.as_str(),
        };
        match opt {
            "--" => opts_done = true,
            "-c" | "--check" => check = true,
            "--quiet" => { quiet = true; warn = false; }
            "--status" => status = true,
            "-b" | "--binary" => { binary = true; binary_set = true; }
            "-t" | "--text" => { binary = false; binary_set = true; }
            "--tag" => tag = true,
            "-z" | "--zero" => zero = true,
            "-w" | "--warn" => { warn = true; quiet = false; }
            "--strict" => strict = true,
            "--ignore-missing" => ignore_missing = true,
            s if !s.starts_with("--") => {
                for c in s[1..].chars() {
                    match c {
                        'c' => check = true,
                        'b' => { binary = true; binary_set = true; }
                        't' => { binary = false; binary_set = true; }
                        'w' => { warn = true; quiet = false; }
                        'z' => zero = true,
                        _ => {
                            crate::applets::err_invalid_opt(io, algo.name(), c);
                            return Ok(1);
                        }
                    }
                }
            }
            _ => {
                crate::applets::err_unrec_opt(io, algo.name(), a);
                return Ok(1);
            }
        }
    }
    if check {
        let bad_msg = if binary_set {
            Some("the --binary and --text options are meaningless when verifying checksums")
        } else if zero {
            Some("the --zero option is not supported when verifying checksums")
        } else if tag {
            Some("the --tag option is meaningless when verifying checksums")
        } else {
            None
        };
        if let Some(m) = bad_msg {
            ctx.errf(format_args!("{}", m));
            return Ok(1);
        }
    } else {
        for (flag, opt) in [
            (quiet, "--quiet"),
            (status, "--status"),
            (strict, "--strict"),
            (ignore_missing, "--ignore-missing"),
            (warn, "--warn"),
        ] {
            if flag {
                ctx.errf(format_args!("the {} option is meaningful only when verifying checksums", opt));
                return Ok(1);
            }
        }
        if tag && binary_set && !binary {
            ctx.errf(format_args!("--tag does not support --text mode"));
            return Ok(1);
        }
    }
    if files.is_empty() {
        files.push("-".into());
    }
    let Some(out_fd) = io.fds[1].as_deref() else {
        ctx.errf(format_args!("write error: Bad file descriptor"));
        return Ok(1);
    };
    let mut out = std::io::BufWriter::new(out_fd);
    let mut st = 0;
    let algo_upper = match algo {
        Algo::Md5 => "MD5",
        Algo::Sha256 => "SHA256",
    };
    if !check {
        let eol: &[u8] = if zero { b"\0" } else { b"\n" };
        for f in &files {
            match ctx.hash_operand(f) {
                Ok(h) => {
                    let esc = !zero && needs_escape(f);
                    let esc_s;
                    let (lead, disp) = if esc {
                        esc_s = escape_name(f, false);
                        ("\\", esc_s.as_str())
                    } else {
                        ("", f.as_str())
                    };
                    let name = crate::shell::decode_raw_bytes(disp);
                    if tag {
                        write!(out, "{}{} (", lead, algo_upper)?;
                        out.write_all(&name)?;
                        write!(out, ") = {}", h)?;
                    } else {
                        write!(out, "{}{} {}", lead, h, if binary { '*' } else { ' ' })?;
                        out.write_all(&name)?;
                    }
                    out.write_all(eol)?;
                }
                Err(e) => {
                    out.flush()?;
                    ctx.errf(format_args!("{}: {}", f, e));
                    st = 1;
                }
            }
        }
        out.flush()?;
        return Ok(st);
    }
    // --check
    let n = algo.hex_len();
    let mut overall_fail = false;
    for list in &files {
        let mut text = Vec::new();
        let from_stdin = input_fd(list) == Some(0);
        let r = if let Some(fd) = input_fd(list) {
            match io.get_fd(fd).map(AsRef::as_ref) {
                Some(f) => {
                    let mut f = f;
                    f.read_to_end(&mut text).map(|_| ())
                }
                None => Err(std::io::ErrorKind::NotConnected.into()),
            }
        } else {
            std::fs::read(crate::path::resolve(&ctx.cwd, list)).map(|t| text = t)
        };
        if let Err(e) = r {
            ctx.errf(format_args!("{}: {}", list, crate::shell::io_err_text(&e)));
            overall_fail = true;
            continue;
        }
        let disp_list = if list == "-" { "standard input" } else { list.as_str() };
        let (mut bad, mut unreadable, mut improper, mut verified, mut valid_lines) =
            (0usize, 0usize, 0usize, 0usize, 0usize);
        // GNU selects the untagged checksum format per input list. In
        // reversed BSD format every byte after the separator is filename data.
        let mut reversed = None;
        for (idx, raw) in text.split(|&b| b == b'\n').enumerate() {
            // GNU parses each newline-delimited record as a C string.
            let raw = &raw[..memchr::memchr(0, raw).unwrap_or(raw.len())];
            let line = crate::shell::encode_raw_cow(raw);
            let line = line.strip_suffix('\r').unwrap_or(&line);
            let trimmed = line.trim_start_matches([' ', '\t']);
            if trimmed.is_empty() || line.starts_with('#') {
                continue;
            }
            let (escaped, rest) = match trimmed.strip_prefix('\\') {
                Some(r) => (true, r),
                None => (false, trimmed),
            };
            let parsed: Option<(String, &str)> = if let Some(after) = rest.strip_prefix(algo_upper) {
                let after = after.strip_prefix([' ', '\t']).unwrap_or(after);
                after.strip_prefix('(').and_then(|s| s.rsplit_once(')')).and_then(|(raw_name, tail)| {
                    let hex_part = tail.trim_start_matches([' ', '\t']).strip_prefix('=')?
                        .trim_start_matches([' ', '\t']);
                    if hex_part.len() == n && hex_part.bytes().all(|b| b.is_ascii_hexdigit()) {
                        Some((hex_part.to_ascii_lowercase(), raw_name))
                    } else {
                        None
                    }
                })
            } else if rest.len() > n + 1
                && rest.as_bytes()[..n].iter().all(|b| b.is_ascii_hexdigit())
                && matches!(rest.as_bytes()[n], b' ' | b'\t')
            {
                let field = &rest[n + 1..];
                let marked = field.strip_prefix([' ', '*']);
                let legacy = reversed.unwrap_or(marked.is_none());
                let name = if legacy { Some(field) } else { marked };
                name.filter(|s| !s.is_empty()).map(|name| {
                    reversed = Some(legacy);
                    (rest[..n].to_ascii_lowercase(), name)
                })
            } else {
                None
            };
            let Some((want, real_name)) = parsed.and_then(|(want, raw_name)| {
                let real = if escaped { unescape_name(raw_name)? } else { raw_name.to_string() };
                if from_stdin && real == "-" { return None; }
                Some((want, real))
            }) else {
                improper += 1;
                if warn && !status {
                    ctx.errf(format_args!("{}: {}: improperly formatted {} checksum line", disp_list, idx + 1, algo_upper));
                }
                continue;
            };
            valid_lines += 1;
            let esc_disp;
            let disp_name = if needs_escape(&real_name) {
                esc_disp = escape_name(&real_name, true);
                esc_disp.as_str()
            } else {
                real_name.as_str()
            };
            let report = |out: &mut dyn Write, suffix: &[u8]| {
                out.write_all(&crate::shell::decode_raw_bytes(disp_name))?;
                out.write_all(suffix)
            };
            match ctx.hash_operand_kind(&real_name) {
                Ok(h) if h == want => {
                    verified += 1;
                    if !quiet && !status {
                        report(&mut out, b": OK\n")?;
                    }
                }
                Ok(_) => {
                    verified += 1;
                    bad += 1;
                    if !status {
                        report(&mut out, b": FAILED\n")?;
                    }
                }
                Err((not_found, e)) => {
                    if ignore_missing && not_found {
                        continue;
                    }
                    unreadable += 1;
                    out.flush()?;
                    ctx.errf(format_args!("{}: {}", disp_name, e));
                    if !status {
                        report(&mut out, b": FAILED open or read\n")?;
                    }
                }
            }
        }
        out.flush()?;
        if valid_lines == 0 {
            ctx.errf(format_args!("{}: no properly formatted checksum lines found", disp_list));
            overall_fail = true;
            continue;
        }
        if !status {
            if improper > 0 {
                ctx.errf(format_args!("WARNING: {} line{} improperly formatted", improper, if improper == 1 { " is" } else { "s are" }));
            }
            if unreadable > 0 {
                ctx.errf(format_args!("WARNING: {} listed file{} could not be read", unreadable, if unreadable == 1 { "" } else { "s" }));
            }
            if bad > 0 {
                ctx.errf(format_args!("WARNING: {} computed checksum{} did NOT match", bad, if bad == 1 { "" } else { "s" }));
            }
        }
        if ignore_missing && verified == 0 && unreadable == 0 {
            if !status {
                ctx.errf(format_args!("{}: no file was verified", disp_list));
            }
            overall_fail = true;
        }
        if bad > 0 || unreadable > 0 || (strict && improper > 0) {
            overall_fail = true;
        }
    }
    Ok(i32::from(overall_fail))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escape_unescape_filenames() {
        assert!(!needs_escape("plain/file.txt"));
        assert!(needs_escape("a\\b"));
        assert!(needs_escape("a\nb"));
        assert!(needs_escape("a\rb"));
        assert_eq!(escape_name("a\\b\nc\rd", false), "a\\\\b\\nc\\rd");
        assert_eq!(escape_name("a\\b\nc\rd", true), "\\a\\\\b\\nc\\rd");
        assert_eq!(unescape_name("a\\\\b\\nc\\rd").as_deref(), Some("a\\b\nc\rd"));
        assert_eq!(unescape_name("bad\\x"), None);
        assert_eq!(unescape_name("trail\\"), None);
    }
}
