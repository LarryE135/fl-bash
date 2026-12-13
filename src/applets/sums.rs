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

struct Ctx<'a> {
    io: &'a Io,
    cwd: PathBuf,
    algo: Algo,
}

impl Ctx<'_> {
    fn err(&self, s: String) {
        self.io.write(2, format!("{}: {}\n", self.algo.name(), s).as_bytes());
    }
    fn hash_operand_kind(&self, name: &str) -> Result<String, (bool, String)> {
        if name == "-" {
            return match self.io.fds[0].as_deref() {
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

pub fn run(algo: Algo, args: Vec<String>, io: &Io, cwd: PathBuf) -> i32 {
    let ctx = Ctx { io, cwd, algo };
    let (mut check, mut quiet, mut status, mut binary, mut tag, mut zero) = (false, false, false, false, false, false);
    let (mut warn, mut strict, mut ignore_missing) = (false, false, false);
    let mut files = vec![];
    let mut opts_done = false;
    for a in &args {
        if opts_done || !a.starts_with('-') || a == "-" {
            files.push(a.clone());
            continue;
        }
        match a.as_str() {
            "--" => opts_done = true,
            "-c" | "--check" => check = true,
            "--quiet" => quiet = true,
            "--status" => status = true,
            "-b" | "--binary" => binary = true,
            "-t" | "--text" => binary = false,
            "--tag" => tag = true,
            "-z" | "--zero" => zero = true,
            "-w" | "--warn" => warn = true,
            "--strict" => strict = true,
            "--ignore-missing" => ignore_missing = true,
            s if !s.starts_with("--") => {
                for c in s[1..].chars() {
                    match c {
                        'c' => check = true,
                        'b' => binary = true,
                        't' => binary = false,
                        'w' => warn = true,
                        'z' => zero = true,
                        _ => {
                            ctx.err(format!("invalid option -- '{}'", c));
                            return 1;
                        }
                    }
                }
            }
            _ => {
                ctx.err(format!("unrecognized option '{}'", a));
                return 1;
            }
        }
    }
    if files.is_empty() {
        files.push("-".into());
    }
    let out_fd = match io.fds[1].clone() {
        Some(f) => f,
        None => return 1,
    };
    let mut out = std::io::BufWriter::new(&*out_fd);
    let mut st = 0;
    if !check {
        for f in &files {
            match ctx.hash_operand(f) {
                Ok(h) => {
                    let line = if tag {
                        let t = match algo {
                            Algo::Md5 => "MD5",
                            Algo::Sha256 => "SHA256",
                        };
                        format!("{} ({}) = {}", t, f, h)
                    } else {
                        format!("{} {}{}", h, if binary { '*' } else { ' ' }, f)
                    };
                    let _ = out.write_all(line.as_bytes());
                    let _ = out.write_all(if zero { b"\0" } else { b"\n" });
                }
                Err(e) => {
                    let _ = out.flush();
                    ctx.err(format!("{}: {}", f, e));
                    st = 1;
                }
            }
        }
        return match out.flush() {
            Err(e) if e.kind() == std::io::ErrorKind::BrokenPipe => 141,
            _ => st,
        };
    }
    // --check
    let (mut bad, mut unreadable, mut improper, mut verified, mut valid_lines) = (0usize, 0usize, 0usize, 0usize, 0usize);
    let algo_upper = match algo {
        Algo::Md5 => "MD5",
        Algo::Sha256 => "SHA256",
    };
    for list in &files {
        let mut text = String::new();
        let r = if list == "-" {
            match io.fds[0].as_deref() {
                Some(f) => {
                    let mut f = f;
                    f.read_to_string(&mut text).map(|_| ())
                }
                None => Ok(()),
            }
        } else {
            std::fs::read_to_string(crate::path::resolve(&ctx.cwd, list)).map(|t| text = t)
        };
        if let Err(e) = r {
            ctx.err(format!("{}: {}", list, crate::shell::io_err_text(&e)));
            st = 1;
            continue;
        }
        let disp_list = if list == "-" { "standard input" } else { list.as_str() };
        for (idx, line) in text.lines().enumerate() {
            let line = line.strip_suffix('\r').unwrap_or(line);
            let n = algo.hex_len();
            let ok_fmt = line.len() > n + 2
                && line.as_bytes()[..n].iter().all(|b| b.is_ascii_hexdigit())
                && line.as_bytes()[n] == b' '
                && matches!(line.as_bytes()[n + 1], b' ' | b'*');
            if !ok_fmt {
                improper += 1;
                if warn && !status {
                    ctx.err(format!("{}: {}: improperly formatted {} checksum line", disp_list, idx + 1, algo_upper));
                }
                continue;
            }
            valid_lines += 1;
            let want = line[..n].to_ascii_lowercase();
            let name = &line[n + 2..];
            match ctx.hash_operand_kind(name) {
                Ok(h) if h == want => {
                    verified += 1;
                    if !quiet && !status {
                        let _ = writeln!(out, "{}: OK", name);
                    }
                }
                Ok(_) => {
                    verified += 1;
                    bad += 1;
                    if !status {
                        let _ = writeln!(out, "{}: FAILED", name);
                    }
                }
                Err((not_found, e)) => {
                    if ignore_missing && not_found {
                        continue;
                    }
                    unreadable += 1;
                    let _ = out.flush();
                    if !status {
                        ctx.err(format!("{}: {}", name, e));
                        let _ = writeln!(out, "{}: FAILED open or read", name);
                    }
                }
            }
        }
    }
    let _ = out.flush();
    if !status {
        if improper > 0 && !warn {
            ctx.err(format!("WARNING: {} line{} improperly formatted", improper, if improper == 1 { " is" } else { "s are" }));
        }
        if unreadable > 0 {
            ctx.err(format!("WARNING: {} listed file{} could not be read", unreadable, if unreadable == 1 { "" } else { "s" }));
        }
        if bad > 0 {
            ctx.err(format!("WARNING: {} computed checksum{} did NOT match", bad, if bad == 1 { "" } else { "s" }));
        }
    }
    if improper > 0 && valid_lines == 0 {
        if !status {
            ctx.err(format!("{}: no properly formatted checksum lines found", files.join(" ")));
        }
        return 1;
    }
    if ignore_missing && valid_lines > 0 && verified == 0 && unreadable == 0 {
        if !status {
            ctx.err(format!("{}: no file was verified", files.join(" ")));
        }
        return 1;
    }
    if bad > 0 || unreadable > 0 || (strict && improper > 0) {
        1
    } else {
        st
    }
}
