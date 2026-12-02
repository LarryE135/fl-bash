//! A self-written subset of GNU `find`. Paths are always printed with `/` separators.
use crate::pattern;
use std::io::Write;
use std::path::Path;
use std::time::SystemTime;

#[derive(Debug, Clone)]
enum Cmp {
    Lt(f64),
    Gt(f64),
    Eq(f64),
}

impl Cmp {
    fn parse(s: &str) -> Option<Cmp> {
        if let Some(r) = s.strip_prefix('+') {
            r.parse().ok().map(Cmp::Gt)
        } else if let Some(r) = s.strip_prefix('-') {
            r.parse().ok().map(Cmp::Lt)
        } else {
            s.parse().ok().map(Cmp::Eq)
        }
    }
    fn test(&self, v: f64) -> bool {
        match self {
            Cmp::Lt(n) => v < *n,
            Cmp::Gt(n) => v > *n,
            Cmp::Eq(n) => v == *n,
        }
    }
}

#[derive(Debug, Clone)]
#[allow(dead_code)]
enum E {
    And(Box<E>, Box<E>),
    Or(Box<E>, Box<E>),
    Not(Box<E>),
    True,
    False,
    Name(pattern::Pattern, bool),
    Path(pattern::Pattern, bool),
    Regex(regex::Regex),
    Type(Vec<char>),
    Size(Cmp, u64),
    Time(Cmp, u64 /*unit secs*/, char /* m a c */),
    Newer(SystemTime),
    Empty,
    Print(bool /*0*/),
    Printf(String),
    Delete,
    Exec(Vec<String>, bool),
    Prune,
    Quit,
}


struct Ctx<'a> {
    out: std::io::BufWriter<Box<dyn Write + 'a>>,
    io: Option<&'a crate::shell::Io>,
    status: i32,
    quit: bool,
    plus_batches: Vec<(Vec<String>, Vec<String>)>,
    now: SystemTime,
}

impl Ctx<'_> {
    fn err(&self, msg: &str) {
        if let Some(io) = self.io {
            io.err(msg);
        } else {
            eprint!("{}", msg);
        }
    }
}

struct Parser<'a> {
    a: &'a [String],
    i: usize,
    maxdepth: Option<usize>,
    mindepth: usize,
    depth_first: bool,
    has_action: bool,
    depth: usize,
}

impl<'a> Parser<'a> {
    fn or(&mut self) -> Result<E, String> {
        let mut l = self.and()?;
        while self.i < self.a.len() && (self.a[self.i] == "-o" || self.a[self.i] == "-or") {
            self.i += 1;
            let r = self.and()?;
            l = E::Or(Box::new(l), Box::new(r));
        }
        Ok(l)
    }
    fn and(&mut self) -> Result<E, String> {
        let mut l = self.not()?;
        loop {
            if self.i >= self.a.len() || self.a[self.i] == "-o" || self.a[self.i] == "-or" || self.a[self.i] == ")" {
                break;
            }
            if self.a[self.i] == "-a" || self.a[self.i] == "-and" {
                self.i += 1;
            }
            let r = self.not()?;
            l = E::And(Box::new(l), Box::new(r));
        }
        Ok(l)
    }
    fn not(&mut self) -> Result<E, String> {
        if self.depth >= 128 {
            return Err("expression nested too deeply".into());
        }
        if self.i < self.a.len() && (self.a[self.i] == "!" || self.a[self.i] == "-not") {
            self.i += 1;
            self.depth += 1;
            let e = self.not();
            self.depth -= 1;
            return Ok(E::Not(Box::new(e?)));
        }
        self.prim()
    }
    fn arg(&mut self, name: &str) -> Result<String, String> {
        self.i += 1;
        self.a.get(self.i).cloned().ok_or_else(|| format!("missing argument to `{}'", name))
    }
    fn prim(&mut self) -> Result<E, String> {
        let t = match self.a.get(self.i) {
            Some(t) => t.clone(),
            None => return Err("expected an expression".into()),
        };
        let e = match t.as_str() {
            "(" => {
                if self.depth >= 128 {
                    return Err("expression nested too deeply".into());
                }
                self.i += 1;
                self.depth += 1;
                let e = self.or();
                self.depth -= 1;
                let e = e?;
                if self.a.get(self.i).map(|s| s.as_str()) != Some(")") {
                    return Err("invalid expression; you have too many '('".into());
                }
                e
            }
            "-name" | "-iname" => {
                let v = self.arg(&t)?;
                let mut p = pattern::compile_str(&v);
                p.nocase = t == "-iname";
                E::Name(p, false)
            }
            "-path" | "-ipath" | "-wholename" | "-iwholename" => {
                let v = self.arg(&t)?;
                let mut p = pattern::compile_str(&v);
                p.nocase = t.starts_with("-i");
                E::Path(p, false)
            }
            "-regex" | "-iregex" => {
                let v = self.arg(&t)?;
                let src = format!("^(?:{})$", crate::applets::grep::ere_to_rust(&v));
                let src = if t == "-iregex" { format!("(?i){}", src) } else { src };
                E::Regex(regex::Regex::new(&src).map_err(|e| e.to_string())?)
            }
            "-type" | "-xtype" => {
                let v = self.arg(&t)?;
                E::Type(v.chars().filter(|c| *c != ',').collect())
            }
            "-size" => {
                let v = self.arg(&t)?;
                let (num, unit) = match v.chars().last() {
                    Some(c) if c.is_ascii_alphabetic() => (&v[..v.len() - 1], c),
                    _ => (v.as_str(), 'b'),
                };
                let u = match unit {
                    'c' => 1,
                    'w' => 2,
                    'k' => 1024,
                    'M' => 1024 * 1024,
                    'G' => 1024 * 1024 * 1024,
                    _ => 512,
                };
                E::Size(Cmp::parse(num).ok_or_else(|| format!("invalid -size argument `{}'", v))?, u)
            }
            "-mtime" | "-atime" | "-ctime" | "-mmin" | "-amin" | "-cmin" => {
                let v = self.arg(&t)?;
                let unit = if t.ends_with("min") { 60 } else { 86400 };
                E::Time(Cmp::parse(&v).ok_or_else(|| format!("invalid argument `{}' to `{}'", v, t))?, unit, t.chars().nth(1).unwrap())
            }
            "-newer" => {
                let v = self.arg(&t)?;
                let m = std::fs::metadata(crate::path::to_native(&v)).and_then(|m| m.modified()).map_err(|_| format!("‘{}’: No such file or directory", v))?;
                E::Newer(m)
            }
            "-empty" => E::Empty,
            "-true" => E::True,
            "-false" => E::False,
            "-print" => {
                self.has_action = true;
                E::Print(false)
            }
            "-print0" => {
                self.has_action = true;
                E::Print(true)
            }
            "-printf" => {
                self.has_action = true;
                E::Printf(self.arg(&t)?)
            }
            "-delete" => {
                self.has_action = true;
                self.depth_first = true;
                E::Delete
            }
            "-prune" => E::Prune,
            "-quit" => E::Quit,
            "-exec" | "-execdir" | "-ok" | "-okdir" => {
                self.has_action = true;
                let mut cmd = vec![];
                let mut plus = false;
                loop {
                    self.i += 1;
                    match self.a.get(self.i) {
                        None => return Err(format!("missing argument to `{}'", t)),
                        Some(s) if s == ";" => break,
                        Some(s) if s == "+" && cmd.last().map(|x: &String| x == "{}").unwrap_or(false) => {
                            plus = true;
                            break;
                        }
                        Some(s) => cmd.push(s.clone()),
                    }
                }
                if cmd.is_empty() {
                    return Err(format!("missing argument to `{}'", t));
                }
                E::Exec(cmd, plus)
            }
            "-maxdepth" | "-mindepth" => {
                let v = self.arg(&t)?;
                let n: usize = v.parse().map_err(|_| format!("Expected a positive decimal integer argument to {}, but got `{}'", t, v))?;
                if t == "-maxdepth" {
                    self.maxdepth = Some(n);
                } else {
                    self.mindepth = n;
                }
                E::True
            }
            "-depth" | "-d" => {
                self.depth_first = true;
                E::True
            }
            "-follow" | "-L" | "-H" | "-P" | "-xdev" | "-mount" | "-noleaf" | "-nowarn" | "-warn" | "-ignore_readdir_race" => E::True,
            "-readable" | "-writable" | "-executable" => E::True,
            "-perm" | "-user" | "-group" | "-uid" | "-gid" | "-links" | "-inum" | "-fstype" => {
                let _ = self.arg(&t)?;
                E::True
            }
            "-nouser" | "-nogroup" => E::False,
            "-ls" | "-fprint" => {
                self.has_action = true;
                E::Print(false)
            }
            _ => return Err(format!("unknown predicate `{}'", t)),
        };
        self.i += 1;
        Ok(e)
    }
}

pub fn main(args: Vec<String>) -> i32 {
    let cwd = std::env::current_dir().unwrap_or_default();
    run_common(args, Box::new(std::io::stdout()), None, &cwd)
}

pub fn run_inproc(args: Vec<String>, io: &crate::shell::Io, cwd: std::path::PathBuf) -> i32 {
    let out_fd = match io.fds[1].as_deref().and_then(|f| f.try_clone().ok()) {
        Some(f) => f,
        None => return 1,
    };
    run_common(args, Box::new(out_fd), Some(io), &cwd)
}

fn run_common<'a>(args: Vec<String>, out_w: Box<dyn Write + 'a>, io: Option<&'a crate::shell::Io>, cwd: &Path) -> i32 {
    let mut i = 0;
    while i < args.len() && matches!(args[i].as_str(), "-L" | "-H" | "-P") {
        i += 1;
    }
    let mut paths = vec![];
    while i < args.len() {
        let a = &args[i];
        if (a.starts_with('-') && a.len() > 1) || a == "(" || a == "!" {
            break;
        }
        paths.push(a.clone());
        i += 1;
    }
    if paths.is_empty() {
        paths.push(".".into());
    }
    let rest = &args[i..];
    let mut p = Parser { a: rest, i: 0, maxdepth: None, mindepth: 0, depth_first: false, has_action: false, depth: 0 };
    let mut expr = if rest.is_empty() {
        E::True
    } else {
        match p.or() {
            Ok(e) => e,
            Err(m) => {
                let msg = format!("find: {}\n", m);
                if let Some(io) = io { io.err(&msg); } else { eprint!("{}", msg); }
                return 1;
            }
        }
    };
    if p.i < rest.len() {
        let msg = format!("find: paths must precede expression: `{}'\n", rest[p.i]);
        if let Some(io) = io { io.err(&msg); } else { eprint!("{}", msg); }
        return 1;
    }
    if !p.has_action {
        expr = E::And(Box::new(expr), Box::new(E::Print(false)));
    }
    let mut ctx = Ctx { out: std::io::BufWriter::with_capacity(64 * 1024, out_w), io, status: 0, quit: false, plus_batches: vec![], now: SystemTime::now() };
    for root in &paths {
        let native = crate::path::resolve(cwd, root).to_string_lossy().to_string();
        if std::fs::symlink_metadata(&native).is_err() {
            ctx.err(&format!("find: ‘{}’: No such file or directory\n", root));
            ctx.status = 1;
            continue;
        }
        visit(root, root, &native, 0, &expr, &p, &mut ctx);
        if ctx.quit {
            break;
        }
    }
    let _ = ctx.out.flush();
    let batches = std::mem::take(&mut ctx.plus_batches);
    for (cmd, files) in batches {
        if files.is_empty() {
            continue;
        }
        let mut argv = vec![];
        for c in &cmd {
            if c == "{}" {
                argv.extend(files.iter().cloned());
            } else {
                argv.push(c.clone());
            }
        }
        if run_cmd(&argv) != 0 {
            ctx.status = 1;
        }
    }
    ctx.status
}

fn visit(root: &str, disp: &str, native: &str, depth: usize, e: &E, p: &Parser, ctx: &mut Ctx<'_>) {
    if ctx.quit {
        return;
    }
    let meta = std::fs::symlink_metadata(native);
    let is_dir = meta.as_ref().map(|m| m.is_dir()).unwrap_or(false);
    let mut pruned = false;
    let in_range = depth >= p.mindepth;
    if !p.depth_first && in_range {
        let (_, pr) = eval(e, root, disp, native, depth, ctx);
        pruned = pr;
    }
    if is_dir && !pruned && p.maxdepth.map_or(true, |m| depth < m) {
        let mut names: Vec<String> = match std::fs::read_dir(native) {
            Ok(rd) => rd.filter_map(|x| x.ok()).map(|x| x.file_name().to_string_lossy().to_string()).collect(),
            Err(err) => {
                ctx.err(&format!("find: ‘{}’: {}\n", disp, crate::shell::io_err_text(&err)));
                ctx.status = 1;
                vec![]
            }
        };
        names.sort();
        for n in names {
            let d = if disp.ends_with('/') { format!("{}{}", disp, n) } else { format!("{}/{}", disp, n) };
            let nat = Path::new(native).join(&n).to_string_lossy().to_string();
            visit(root, &d, &nat, depth + 1, e, p, ctx);
            if ctx.quit {
                return;
            }
        }
    }
    if p.depth_first && in_range {
        eval(e, root, disp, native, depth, ctx);
    }
}

fn basename(disp: &str) -> String {
    let t = disp.trim_end_matches('/');
    if t.is_empty() {
        return "/".into();
    }
    t.rsplit('/').next().unwrap_or(t).to_string()
}

/// Returns (result, prune)
fn eval(e: &E, root: &str, disp: &str, native: &str, depth: usize, ctx: &mut Ctx<'_>) -> (bool, bool) {
    match e {
        E::And(a, b) => {
            let (r, p1) = eval(a, root, disp, native, depth, ctx);
            if !r || ctx.quit {
                return (false, p1);
            }
            let (r2, p2) = eval(b, root, disp, native, depth, ctx);
            (r2, p1 || p2)
        }
        E::Or(a, b) => {
            let (r, p1) = eval(a, root, disp, native, depth, ctx);
            if r || ctx.quit {
                return (true, p1);
            }
            let (r2, p2) = eval(b, root, disp, native, depth, ctx);
            (r2, p1 || p2)
        }
        E::Not(a) => {
            let (r, p) = eval(a, root, disp, native, depth, ctx);
            (!r, p)
        }
        E::True => (true, false),
        E::False => (false, false),
        E::Prune => (true, true),
        E::Quit => {
            ctx.quit = true;
            (true, false)
        }
        E::Name(p, _) => (p.matches(&basename(disp)), false),
        E::Path(p, _) => (p.matches(disp), false),
        E::Regex(r) => (r.is_match(disp), false),
        E::Type(ts) => {
            let m = match std::fs::symlink_metadata(native) {
                Ok(m) => m,
                Err(_) => return (false, false),
            };
            let ft = m.file_type();
            let c = if ft.is_symlink() {
                'l'
            } else if ft.is_dir() {
                'd'
            } else if ft.is_file() {
                'f'
            } else {
                'p'
            };
            (ts.contains(&c), false)
        }
        E::Size(cmp, unit) => {
            let len = std::fs::symlink_metadata(native).map(|m| m.len()).unwrap_or(0);
            let v = (len + unit - 1) / unit;
            (cmp.test(v as f64), false)
        }
        E::Time(cmp, unit, kind) => {
            let m = match std::fs::symlink_metadata(native) {
                Ok(m) => m,
                Err(_) => return (false, false),
            };
            let t = match kind {
                'a' => m.accessed(),
                _ => m.modified(),
            };
            let t = match t {
                Ok(t) => t,
                Err(_) => return (false, false),
            };
            let age = ctx.now.duration_since(t).map(|d| d.as_secs_f64()).unwrap_or(0.0);
            let v = if *unit == 60 {
                // -mmin: GNU compares rounded-up minutes
                (age / 60.0).ceil()
            } else {
                (age / 86400.0).floor()
            };
            (cmp.test(v), false)
        }
        E::Newer(t) => (std::fs::symlink_metadata(native).and_then(|m| m.modified()).map(|m| m > *t).unwrap_or(false), false),
        E::Empty => {
            let m = match std::fs::symlink_metadata(native) {
                Ok(m) => m,
                Err(_) => return (false, false),
            };
            if m.is_dir() {
                (std::fs::read_dir(native).map(|mut r| r.next().is_none()).unwrap_or(false), false)
            } else {
                (m.is_file() && m.len() == 0, false)
            }
        }
        E::Print(zero) => {
            let _ = ctx.out.write_all(disp.as_bytes());
            let _ = ctx.out.write_all(if *zero { b"\0" } else { b"\n" });
            (true, false)
        }
        E::Printf(fmt) => {
            let s = find_printf(fmt, root, disp, native, depth);
            let _ = ctx.out.write_all(s.as_bytes());
            (true, false)
        }
        E::Delete => {
            let meta = std::fs::symlink_metadata(native);
            let is_real_dir = meta.as_ref().map(|m| m.file_type().is_dir()).unwrap_or(false);
            let r = if is_real_dir {
                std::fs::remove_dir(native)
            } else {
                std::fs::remove_file(native).or_else(|e| {
                    // On Windows, a directory symlink / junction is removed via remove_dir (removes the link only).
                    if cfg!(windows) && meta.as_ref().map(|m| m.file_type().is_symlink()).unwrap_or(false) {
                        std::fs::remove_dir(native)
                    } else {
                        Err(e)
                    }
                })
            };
            if let Err(err) = r {
                if disp != "." {
                    ctx.err(&format!("find: cannot delete ‘{}’: {}\n", disp, crate::shell::io_err_text(&err)));
                    ctx.status = 1;
                }
                return (false, false);
            }
            (true, false)
        }
        E::Exec(cmd, plus) => {
            if *plus {
                if let Some(b) = ctx.plus_batches.iter_mut().find(|(c, _)| c == cmd) {
                    b.1.push(disp.to_string());
                } else {
                    ctx.plus_batches.push((cmd.clone(), vec![disp.to_string()]));
                }
                return (true, false);
            }
            let argv: Vec<String> = cmd.iter().map(|c| c.replace("{}", disp)).collect();
            let _ = ctx.out.flush();
            (run_cmd(&argv) == 0, false)
        }
    }
}

fn find_printf(fmt: &str, root: &str, disp: &str, native: &str, depth: usize) -> String {
    let cs: Vec<char> = fmt.chars().collect();
    let mut o = String::new();
    let mut i = 0;
    while i < cs.len() {
        let c = cs[i];
        if c == '\\' && i + 1 < cs.len() {
            match cs[i + 1] {
                'n' => o.push('\n'),
                't' => o.push('\t'),
                '0' => o.push('\0'),
                '\\' => o.push('\\'),
                x => {
                    o.push('\\');
                    o.push(x)
                }
            }
            i += 2;
            continue;
        }
        if c == '%' && i + 1 < cs.len() {
            let m = std::fs::symlink_metadata(native).ok();
            match cs[i + 1] {
                'p' => o.push_str(disp),
                'f' => o.push_str(&basename(disp)),
                'P' => o.push_str(disp.strip_prefix(root).map(|s| s.trim_start_matches('/')).unwrap_or(disp)),
                'h' => {
                    let t = disp.trim_end_matches('/');
                    o.push_str(match t.rfind('/') {
                        Some(0) => "/",
                        Some(p) => &t[..p],
                        None => ".",
                    })
                }
                's' => o.push_str(&m.map(|m| m.len()).unwrap_or(0).to_string()),
                'd' => o.push_str(&depth.to_string()),
                'y' => o.push(m.map(|m| if m.is_dir() { 'd' } else if m.file_type().is_symlink() { 'l' } else { 'f' }).unwrap_or('U')),
                'T' | 't' => {
                    let secs = m.and_then(|m| m.modified().ok()).and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok()).map(|d| d.as_secs()).unwrap_or(0);
                    if cs[i + 1] == 'T' && i + 2 < cs.len() {
                        o.push_str(&secs.to_string());
                        i += 1;
                    } else {
                        o.push_str(&secs.to_string());
                    }
                }
                '%' => o.push('%'),
                x => {
                    o.push('%');
                    o.push(x)
                }
            }
            i += 2;
            continue;
        }
        o.push(c);
        i += 1;
    }
    o
}

/// Run a command through a fresh flash-sh so applets and PATH are resolved the same way.
pub fn run_cmd(argv: &[String]) -> i32 {
    let exe = match std::env::current_exe() {
        Ok(e) => e,
        Err(_) => return 127,
    };
    let mut c = std::process::Command::new(exe);
    c.arg("-c").arg("\"$@\"").arg("flash-sh");
    for a in argv {
        c.arg(a);
    }
    match c.status() {
        Ok(s) => crate::proc::status_code(s),
        Err(_) => 127,
    }
}
