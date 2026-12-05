//! Shell state and the executor (walks the AST and runs it).
use crate::ast::*;
use crate::{applets, builtins, path, proc};
use std::collections::BTreeMap;

/// Hash map with a fast non-cryptographic hasher (variable names are short and not attacker-chosen).
pub type HashMap<K, V> = std::collections::HashMap<K, V, rustc_hash::FxBuildHasher>;

/// Global variables, shared copy-on-write: `$(...)`, pipelines and subshells clone the whole
/// shell, but most of them never assign a global, so the table is only copied on first write.
#[derive(Clone, Default)]
pub struct Globals(Arc<HashMap<String, Var>>);

impl std::ops::Deref for Globals {
    type Target = HashMap<String, Var>;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl std::ops::DerefMut for Globals {
    fn deref_mut(&mut self) -> &mut Self::Target {
        Arc::make_mut(&mut self.0)
    }
}
use std::fs::File;
use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

pub type Fd = Arc<File>;

/// Set when flash-sh runs a script file (not -c / stdin): bash then exits with 1, not 127,
/// after a fatal expansion error (`${x:?}`, set -u).
pub static SCRIPT_FILE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub static RNG: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

pub fn fatal_expansion_status() -> i32 {
    if SCRIPT_FILE.load(std::sync::atomic::Ordering::Relaxed) {
        1
    } else {
        127
    }
}

/// The file descriptors a command sees (0..9). Cloning shares the underlying files.
#[derive(Clone, Default)]
pub struct Io {
    pub fds: [Option<Fd>; 10],
}

/// Encode arbitrary raw bytes into a Rust String without losing non-UTF-8 bytes:
/// valid UTF-8 chunks pass through untouched; lone/invalid bytes 0x80..=0xFF are mapped
/// to Supplementary Private Use Area code points U+10FF80..=U+10FFFF (zero `unsafe`).
pub fn encode_raw_bytes(bytes: &[u8]) -> String {
    if let Ok(s) = std::str::from_utf8(bytes) {
        return s.to_string();
    }
    let mut out = String::with_capacity(bytes.len());
    let mut rest = bytes;
    while !rest.is_empty() {
        match std::str::from_utf8(rest) {
            Ok(s) => {
                out.push_str(s);
                break;
            }
            Err(e) => {
                let valid = e.valid_up_to();
                if valid > 0 {
                    out.push_str(std::str::from_utf8(&rest[..valid]).unwrap());
                }
                let bad_len = e.error_len().unwrap_or(rest.len() - valid);
                for &b in &rest[valid..valid + bad_len] {
                    out.push(char::from_u32(0x10FF00 + b as u32).unwrap_or('\u{FFFD}'));
                }
                rest = &rest[valid + bad_len..];
            }
        }
    }
    out
}

/// Restore any U+10FF80..=U+10FFFF raw-byte sentinels back to their original 0x80..=0xFF bytes.
/// Zero-copy fast path when no 0xF4 lead byte is present.
pub fn decode_raw_bytes(s: &str) -> std::borrow::Cow<'_, [u8]> {
    if !s.as_bytes().contains(&0xF4) {
        return std::borrow::Cow::Borrowed(s.as_bytes());
    }
    let mut out = Vec::with_capacity(s.len());
    let mut tmp = [0u8; 4];
    for c in s.chars() {
        let u = c as u32;
        if (0x10FF80..=0x10FFFF).contains(&u) {
            out.push((u - 0x10FF00) as u8);
        } else {
            out.extend_from_slice(c.encode_utf8(&mut tmp).as_bytes());
        }
    }
    std::borrow::Cow::Owned(out)
}

impl Io {
    pub fn from_std() -> Io {
        let mut io = Io::default();
        io.fds[0] = dup_std(0).map(Arc::new);
        io.fds[1] = dup_std(1).map(Arc::new);
        io.fds[2] = dup_std(2).map(Arc::new);
        io
    }
    pub fn write(&self, fd: usize, data: &[u8]) -> bool {
        match &self.fds[fd] {
            Some(f) => buffered_write(f, data),
            None => false,
        }
    }
    pub fn out(&self, s: &str) -> bool {
        self.write(1, &decode_raw_bytes(s))
    }
    pub fn err(&self, s: &str) {
        self.write(2, &decode_raw_bytes(s));
    }
}

// ------------------------------------------------------------------ output buffering (r4)
//
// Builtins (echo, printf, ...) used to make one write() system call per call. Writes to a *pipe*
// are now collected per thread, up to 16 KiB or 50 ms, and flushed before anything that could
// observe the order: starting a process, an in-process applet, a pipeline, $(...), read, wait,
// and the end of the thread / script. Regular files and consoles are still written directly,
// so `echo x > f; [ -s f ]` and interactive output behave exactly as before.

const OUTBUF_MAX: usize = 16 * 1024;
const OUTBUF_AGE: std::time::Duration = std::time::Duration::from_millis(50);

#[derive(Default)]
struct OutBuf {
    fd: Option<Fd>,
    data: Vec<u8>,
    since: Option<std::time::Instant>,
    /// last "is this a pipe?" answer; the Weak keeps the allocation (and so the address) unique
    kind: Option<(std::sync::Weak<File>, bool)>,
}

impl OutBuf {
    fn flush(&mut self) -> bool {
        let ok = match self.fd.take() {
            Some(f) if !self.data.is_empty() => write_raw(&f, &self.data),
            _ => true,
        };
        self.data.clear();
        self.since = None;
        ok
    }
}

thread_local! {
    static OUTBUF: std::cell::RefCell<OutBuf> = std::cell::RefCell::new(OutBuf::default());
    /// set when a write hit a closed pipe: the command list stops with status 141 (SIGPIPE)
    pub static PIPE_BROKEN: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

fn outbuf_enabled() -> bool {
    use std::sync::OnceLock;
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("FLASH_SH_NO_OUTBUF").is_none())
}

fn write_raw(f: &Fd, data: &[u8]) -> bool {
    match (&**f).write_all(data) {
        Ok(()) => true,
        Err(e) => {
            if e.kind() == std::io::ErrorKind::BrokenPipe || e.raw_os_error() == Some(232) {
                PIPE_BROKEN.with(|b| b.set(true));
            }
            false
        }
    }
}

#[cfg(unix)]
fn is_pipe(f: &File) -> bool {
    use std::os::unix::fs::FileTypeExt;
    f.metadata().map(|m| m.file_type().is_fifo() || m.file_type().is_socket()).unwrap_or(false)
}

#[cfg(windows)]
fn is_pipe(f: &File) -> bool {
    use std::os::windows::io::AsRawHandle;
    unsafe { windows_sys::Win32::Storage::FileSystem::GetFileType(f.as_raw_handle() as _) == 3 /* FILE_TYPE_PIPE */ }
}

fn buffered_write(f: &Fd, data: &[u8]) -> bool {
    if !outbuf_enabled() {
        return write_raw(f, data);
    }
    OUTBUF.with(|b| {
        let mut b = b.borrow_mut();
        let same = b.fd.as_ref().is_some_and(|g| Arc::ptr_eq(g, f));
        if !same {
            if !b.flush() {
                return false;
            }
            let pipe = match &b.kind {
                Some((w, k)) if std::sync::Weak::ptr_eq(w, &Arc::downgrade(f)) => *k,
                _ => {
                    let k = is_pipe(f);
                    b.kind = Some((Arc::downgrade(f), k));
                    k
                }
            };
            if !pipe || data.len() >= OUTBUF_MAX {
                return write_raw(f, data);
            }
            b.fd = Some(f.clone());
            b.since = Some(std::time::Instant::now());
        }
        b.data.extend_from_slice(data);
        if b.data.len() >= OUTBUF_MAX || b.since.is_some_and(|t| t.elapsed() >= OUTBUF_AGE) {
            return b.flush();
        }
        true
    })
}

/// Write out this thread's buffered builtin output (see above).
pub fn flush_out() {
    OUTBUF.with(|b| {
        if let Ok(mut b) = b.try_borrow_mut() {
            b.flush();
        }
    });
}

#[cfg(unix)]
fn dup_std(n: i32) -> Option<File> {
    use std::os::fd::BorrowedFd;
    if n < 0 || unsafe { libc::fcntl(n, libc::F_GETFD) } < 0 {
        return None;
    }
    let b = unsafe { BorrowedFd::borrow_raw(n) };
    b.try_clone_to_owned().ok().map(File::from)
}

#[cfg(windows)]
fn dup_std(n: i32) -> Option<File> {
    use std::os::windows::io::AsHandle;
    let h = match n {
        0 => std::io::stdin().as_handle().try_clone_to_owned(),
        1 => std::io::stdout().as_handle().try_clone_to_owned(),
        _ => std::io::stderr().as_handle().try_clone_to_owned(),
    };
    h.ok().map(File::from)
}

pub fn make_pipe() -> std::io::Result<(File, File)> {
    let (r, w) = std::io::pipe()?;
    #[cfg(unix)]
    {
        use std::os::fd::OwnedFd;
        Ok((File::from(OwnedFd::from(r)), File::from(OwnedFd::from(w))))
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::OwnedHandle;
        Ok((File::from(OwnedHandle::from(r)), File::from(OwnedHandle::from(w))))
    }
}

/// Non-local control flow.
#[derive(Debug, Clone)]
pub enum Flow {
    Break(usize),
    Continue(usize),
    Return(i32),
    Exit(i32),
}

pub type R<T> = Result<T, Flow>;

/// Associative array that lists its keys in the order bash does: bash keeps them in a hash
/// table of 1024 buckets (FNV-1 hash of the key), walks the buckets in order and puts the newest
/// key first within a bucket. Scripts' output (`${!h[@]}`, `declare -p`) then matches bash.
#[derive(Clone, Debug, Default)]
pub struct AMap {
    m: HashMap<String, (u64, String)>,
    seq: u64,
}

fn bash_hash_bucket(s: &str) -> u32 {
    let mut h: u32 = 2166136261;
    for b in s.bytes() {
        h = h.wrapping_mul(16777619);
        h ^= b as u32;
    }
    h & 1023
}

impl AMap {
    pub fn get(&self, k: &str) -> Option<&String> {
        self.m.get(k).map(|x| &x.1)
    }
    pub fn insert(&mut self, k: String, v: String) {
        if let Some(e) = self.m.get_mut(&k) {
            e.1 = v;
        } else {
            self.seq += 1;
            self.m.insert(k, (self.seq, v));
        }
    }
    pub fn remove(&mut self, k: &str) -> Option<String> {
        self.m.remove(k).map(|x| x.1)
    }
    pub fn contains_key(&self, k: &str) -> bool {
        self.m.contains_key(k)
    }
    pub fn len(&self) -> usize {
        self.m.len()
    }
    #[allow(dead_code)]
    pub fn is_empty(&self) -> bool {
        self.m.is_empty()
    }
    /// entries in bash's order
    pub fn iter(&self) -> std::vec::IntoIter<(&String, &String)> {
        let mut v: Vec<(u32, u64, &String, &String)> =
            self.m.iter().map(|(k, (q, val))| (bash_hash_bucket(k), *q, k, val)).collect();
        v.sort_by(|a, b| a.0.cmp(&b.0).then(b.1.cmp(&a.1)));
        v.into_iter().map(|(_, _, k, val)| (k, val)).collect::<Vec<_>>().into_iter()
    }
    pub fn keys(&self) -> impl Iterator<Item = &String> {
        self.iter().map(|(k, _)| k)
    }
    pub fn values(&self) -> impl Iterator<Item = &String> {
        self.iter().map(|(_, v)| v)
    }
}

#[derive(Clone, Debug)]
pub enum Value {
    Str(String),
    Arr(BTreeMap<usize, String>),
    Assoc(AMap),
}

#[derive(Clone, Debug)]
pub struct Var {
    pub val: Value,
    pub exported: bool,
    pub readonly: bool,
    pub integer: bool,
    /// `local x` without value: declared but unset
    pub unset: bool,
    /// `declare -n` / `local -n`: the value is the name of the variable this one refers to
    pub nref: bool,
}

impl Var {
    pub fn new(s: String) -> Var {
        Var { val: Value::Str(s), exported: false, readonly: false, integer: false, unset: false, nref: false }
    }
    pub fn scalar(&self) -> Option<String> {
        if self.unset {
            return None;
        }
        match &self.val {
            Value::Str(s) => Some(s.clone()),
            Value::Arr(m) => m.get(&0).cloned(),
            Value::Assoc(m) => m.get("0").cloned(),
        }
    }
}

#[derive(Clone, Default, Debug)]
pub struct Opts {
    pub errexit: bool,
    pub errtrace: bool,
    pub nounset: bool,
    pub pipefail: bool,
    pub xtrace: bool,
    pub noglob: bool,
    pub nullglob: bool,
    pub dotglob: bool,
    pub failglob: bool,
    pub globstar: bool,
    pub noclobber: bool,
    pub nocasematch: bool,
    pub allexport: bool,
    pub nocaseglob: bool,
    /// shopt options flash-sh accepts but does not act on (extglob is always on): only remembered
    pub misc_shopt: Vec<String>,
}


#[derive(Clone)]
pub struct Shell {
    pub globals: Globals,
    pub locals: Vec<HashMap<String, Var>>,
    pub funcs: HashMap<String, Arc<Command>>,
    pub pos: Vec<String>,
    pub arg0: String,
    pub status: i32,
    pub opts: Opts,
    pub cwd: PathBuf,
    pub cond_depth: usize,
    pub func_names: Vec<String>,
    pub loop_depth: usize,
    pub last_bg: Option<u32>,
    pub jobs: Arc<Mutex<crate::jobs::Table>>,
    /// $BASHPID: the process id for the main shell, a shell-side id for thread subshells.
    pub bashpid: u32,
    pub in_trap: bool,
    /// counts $(...) runs: an assignment-only command takes the status of its last one
    pub cmdsubs: u64,
    /// set once any nameref exists, so plain scripts skip the resolution step
    pub has_nref: bool,
    /// $_ : last argument of the previous simple command
    pub last_arg: String,
    /// while a trap runs, $LINENO reports the line that triggered it (like bash)
    pub trap_line: Option<usize>,
    pub traps: HashMap<String, String>,
    pub subshell: usize,
    /// inside `( )` or `$( )`: a fatal expansion error (`set -u`) ends it with status 1, as in
    /// bash, not the 127 of the main shell or a pipeline element
    pub paren_sub: bool,
    pub dir_stack: Vec<PathBuf>,
    pub line: usize,
    pub start: std::time::Instant,
    pub shell_pid: u32,
    pub getopts_sub: usize,
    pub source_depth: usize,
    pub source_stack: Vec<String>,
    /// > 0 while a `${!x}` target's subscript is evaluated: arithmetic may only read
    /// (no `=`, compound assignment, `++` or `--`), even through variable values
    pub arith_ro: u32,
    /// a fatal error inside a builtin that reports by status (`read 'a[1+]'`): the status
    /// the shell exits with once the builtin returns, like bash's expansion errors
    pub pending_exit: Option<i32>,
    /// `test -v 'a[SUB]'` results, evaluated before the (read-only) test runs
    pub test_v: Vec<(String, bool)>,
    /// Current file creation mask (`umask`), defaults to 0o022.
    pub umask: u32,
}


pub enum Resolved {
    Applet(String),
    Path(PathBuf),
    /// `sh` / `bash`: this flash-sh itself, started again (see `self_shell`)
    SelfShell,
    NotFound,
}

/// `/dev/stdin` `/dev/stdout` `/dev/stderr` `/dev/fd/0`…`/dev/fd/9`: the descriptor they name.
fn dev_std_fd(target: &str) -> Option<usize> {
    match target {
        "/dev/stdin" => Some(0),
        "/dev/stdout" => Some(1),
        "/dev/stderr" => Some(2),
        _ => {
            let n = target.strip_prefix("/dev/fd/")?;
            if n.len() == 1 && n.as_bytes()[0].is_ascii_digit() {
                Some((n.as_bytes()[0] - b'0') as usize)
            } else {
                None
            }
        }
    }
}

/// `exec` with only redirections (`exec >(tee log)`, `exec 3> >(cat)`): they stay in force.
fn is_bare_exec(sc: &SimpleCmd) -> bool {
    sc.words.len() == 1 && matches!(sc.words[0].parts.as_slice(), [WordPart::Lit(t)] if t == "exec")
}

/// `sh` and `bash` run this flash-sh. Always on Windows (there is no sh there, and `bash` on
/// PATH is usually System32\bash.exe, the WSL launcher); elsewhere only when PATH has neither
/// (FLASH_SH_SELF_SH=1 forces it, for tests). FLASH_SH_SELF_SH=0 turns it off.
pub fn self_shell(name: &str) -> bool {
    if name != "sh" && name != "bash" {
        return false;
    }
    match std::env::var("FLASH_SH_SELF_SH").as_deref() {
        Ok("0") => false,
        Ok("1") => true,
        _ => path::IS_WIN,
    }
}

impl Shell {
    pub fn new(arg0: &str, args: Vec<String>) -> Shell {
        let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        let mut sh = Shell {
            globals: Globals::default(),
            locals: vec![],
            funcs: HashMap::default(),
            pos: args,
            arg0: arg0.to_string(),
            status: 0,
            opts: Opts::default(),
            cwd,
            cond_depth: 0,
            func_names: vec![],
            loop_depth: 0,
            last_bg: None,
            jobs: Arc::new(Mutex::new(crate::jobs::Table::default())),
            bashpid: std::process::id(),
            in_trap: false,
            cmdsubs: 0,
            has_nref: false,
            last_arg: String::new(),
            trap_line: None,
            traps: HashMap::default(),
            subshell: 0,
            paren_sub: false,
            dir_stack: vec![],
            line: 0,
            start: std::time::Instant::now(),
            shell_pid: std::process::id(),
            getopts_sub: 1,
            source_depth: 0,
            source_stack: vec![],
            arith_ro: 0,
            pending_exit: None,
            test_v: Vec::new(),
            umask: {
                #[cfg(unix)]
                {
                    static INIT_UMASK: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
                    *INIT_UMASK.get_or_init(|| unsafe {
                        let m = libc::umask(0o022);
                        libc::umask(m);
                        m as u32
                    })
                }
                #[cfg(not(unix))]
                {
                    0o022
                }
            },
        };
        for (k, v) in std::env::vars_os() {
            let k = k.to_string_lossy().to_string();
            let v = v.to_string_lossy().to_string();
            let k = if path::IS_WIN && k.eq_ignore_ascii_case("PATH") { "PATH".to_string() } else { k };
            let mut var = Var::new(v);
            var.exported = true;
            sh.globals.insert(k, var);
        }
        let no_auto_home = sh.globals.remove("FLASH_SH_NO_HOME").is_some();
        if path::IS_WIN {
            // Like Git Bash: a native HOME (C:\Users\x) is shown to scripts as /c/Users/x, so
            // `cd ~; [ "$PWD" = "$HOME" ]` holds. It is converted back for native children.
            if let Some(h) = sh.get_str("HOME") {
                let b = h.as_bytes();
                if b.len() >= 2 && b[1] == b':' || h.contains('\\') {
                    if let Some(v) = sh.globals.get_mut("HOME") {
                        v.val = Value::Str(path::native_to_posix_w(&h, true));
                    }
                }
            }
            if !no_auto_home && sh.get_str("HOME").is_none() {
                if let Some(up) = sh.get_str("USERPROFILE") {
                    let mut v = Var::new(path::native_to_posix_w(&up, true));
                    v.exported = true;
                    sh.globals.insert("HOME".into(), v);
                }
            }
        }
        let pwd = path::to_posix(&sh.cwd);
        let mut v = Var::new(pwd);
        v.exported = true;
        sh.globals.insert("PWD".into(), v);
        sh.globals.entry("IFS".into()).or_insert_with(|| Var::new(" \t\n".into()));
        sh.globals.insert("IFS".into(), Var::new(" \t\n".into()));
        sh.globals.insert("OPTIND".into(), Var::new("1".into()));
        sh.globals.insert("BASH_VERSION".into(), Var::new("5.2.0(1)-flash".into()));
        let vi: BTreeMap<usize, String> = ["5", "2", "0", "1", "release", if path::IS_WIN { "x86_64-pc-msys" } else { "x86_64-pc-linux-gnu" }]
            .iter()
            .enumerate()
            .map(|(i, s)| (i, s.to_string()))
            .collect();
        sh.globals.insert("BASH_VERSINFO".into(), Var { val: Value::Arr(vi), readonly: true, ..Var::new(String::new()) });
        if let Ok(exe) = std::env::current_exe() {
            sh.globals.insert("BASH".into(), Var::new(path::to_posix(&exe)));
        }
        sh.globals.insert("FLASH_SH".into(), Var::new(env!("CARGO_PKG_VERSION").into()));
        let os = if path::IS_WIN { "msys" } else { "linux-gnu" };
        sh.globals.insert("OSTYPE".into(), Var::new(os.into()));
        let shlvl = sh.get_str("SHLVL").and_then(|s| s.trim().parse::<i64>().ok()).unwrap_or(0).max(0) + 1;
        let mut sv = Var::new(shlvl.to_string());
        sv.exported = true;
        sh.globals.insert("SHLVL".into(), sv);
        sh
    }

    // ------------------------------------------------------------ variables

    pub fn lookup(&self, name: &str) -> Option<&Var> {
        if self.has_nref {
            let n = self.resolve_ref(name);
            return self.lookup_raw(&n);
        }
        self.lookup_raw(name)
    }

    pub fn lookup_raw(&self, name: &str) -> Option<&Var> {
        for f in self.locals.iter().rev() {
            if let Some(v) = f.get(name) {
                return Some(v);
            }
        }
        self.globals.get(name)
    }

    /// Follow `declare -n` references (at most 8 hops, like bash's loop guard).
    pub fn resolve_ref<'a>(&self, name: &'a str) -> std::borrow::Cow<'a, str> {
        if !self.has_nref {
            return std::borrow::Cow::Borrowed(name);
        }
        let mut cur: std::borrow::Cow<'a, str> = std::borrow::Cow::Borrowed(name);
        for _ in 0..8 {
            match self.lookup_raw(&cur) {
                Some(v) if v.nref && !v.unset => match &v.val {
                    Value::Str(t) if !t.is_empty() && t.as_str() != cur.as_ref() => cur = std::borrow::Cow::Owned(t.clone()),
                    _ => break,
                },
                _ => break,
            }
        }
        cur
    }

    fn lookup_mut(&mut self, name: &str) -> Option<&mut Var> {
        if self.has_nref {
            let n = self.resolve_ref(name).into_owned();
            return self.lookup_mut_raw(&n);
        }
        self.lookup_mut_raw(name)
    }

    fn lookup_mut_raw(&mut self, name: &str) -> Option<&mut Var> {
        // One hash lookup per frame, no unsafe: `find_map` hands the `&mut` out through the
        // iterator, and `globals` is a field disjoint from `locals`, so both borrows are fine.
        // (Returning `f.get_mut(name)` from inside a `for` loop is what NLL rejects.)
        self.locals.iter_mut().rev().find_map(|f| f.get_mut(name)).or_else(|| self.globals.get_mut(name))
    }

    pub fn get_str(&self, name: &str) -> Option<String> {
        match name {
            "RANDOM" => {
                // xorshift seeded from the clock, or from `RANDOM=n` (then reproducible, like bash)
                use std::sync::atomic::Ordering::SeqCst;
                let mut x = RNG.load(SeqCst);
                if x == 0 {
                    x = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos() as u64 | 1;
                }
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                RNG.store(x, SeqCst);
                return Some(((x >> 33) % 32768).to_string());
            }
            "EPOCHSECONDS" => return Some(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs().to_string()),
            "EPOCHREALTIME" => {
                let d = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap();
                return Some(format!("{}.{:06}", d.as_secs(), d.subsec_micros()));
            }
            "_" => return Some(self.last_arg.clone()),
            "SECONDS" => return Some(self.start.elapsed().as_secs().to_string()),
            "LINENO" => return Some(self.trap_line.unwrap_or(self.line).to_string()),
            "BASHPID" => return Some(self.bashpid.to_string()),
            "FUNCNAME" => return self.func_names.last().cloned(),
            "BASH_SOURCE" => return self.source_stack.last().cloned(),
            _ => {}
        }
        self.lookup(name).and_then(|v| v.scalar())
    }

    pub fn is_set(&self, name: &str) -> bool {
        self.lookup(name).map_or(false, |v| !v.unset)
    }

    pub fn set_var(&mut self, name: &str, val: String) -> Result<(), String> {
        if name == "RANDOM" {
            let seed: u64 = val.trim().parse().unwrap_or(0);
            RNG.store(seed.wrapping_mul(0x9E3779B97F4A7C15) | 1, std::sync::atomic::Ordering::SeqCst);
            return Ok(());
        }
        let allexport = self.opts.allexport;
        if let Some(v) = self.lookup_mut(name) {
            if v.readonly {
                return Err(format!("{}: readonly variable", name));
            }
            v.unset = false;
            match &mut v.val {
                Value::Arr(m) => {
                    m.insert(0, val);
                }
                Value::Assoc(m) => {
                    m.insert("0".into(), val);
                }
                Value::Str(s) => *s = val,
            }
            if allexport {
                v.exported = true;
            }
            return Ok(());
        }
        let mut v = Var::new(val);
        v.exported = allexport;
        let name = self.resolve_ref(name).into_owned();
        self.globals.insert(name, v);
        Ok(())
    }

    /// Like `set_var`, reusing an existing `Value::Str` heap allocation in place (used by `read`
    /// loops so 1M-line reads allocate zero `String`s per iteration).
    pub fn set_var_str(&mut self, name: &str, val: &str) -> Result<(), String> {
        if name == "RANDOM" {
            let seed: u64 = val.trim().parse().unwrap_or(0);
            RNG.store(seed.wrapping_mul(0x9E3779B97F4A7C15) | 1, std::sync::atomic::Ordering::SeqCst);
            return Ok(());
        }
        let allexport = self.opts.allexport;
        if let Some(v) = self.lookup_mut(name) {
            if v.readonly {
                return Err(format!("{}: readonly variable", name));
            }
            v.unset = false;
            match &mut v.val {
                Value::Arr(m) => {
                    m.insert(0, val.to_string());
                }
                Value::Assoc(m) => {
                    m.insert("0".into(), val.to_string());
                }
                Value::Str(s) => {
                    s.clear();
                    s.push_str(val);
                }
            }
            if allexport {
                v.exported = true;
            }
            return Ok(());
        }
        let mut v = Var::new(val.to_string());
        v.exported = allexport;
        let name = self.resolve_ref(name).into_owned();
        self.globals.insert(name, v);
        Ok(())
    }

    /// `set_var(name, v.to_string())`, but rewriting the existing string in place when the
    /// variable already holds a plain string (arithmetic loops: no new allocation per step).
    pub fn set_var_int(&mut self, name: &str, v: i64) -> Result<(), String> {
        if name != "RANDOM" {
            let allexport = self.opts.allexport;
            if let Some(var) = self.lookup_mut(name) {
                if !var.readonly {
                    if let Value::Str(s) = &mut var.val {
                        use std::fmt::Write as _;
                        var.unset = false;
                        s.clear();
                        let _ = write!(s, "{}", v);
                        if allexport {
                            var.exported = true;
                        }
                        return Ok(());
                    }
                }
            }
        }
        self.set_var(name, v.to_string())
    }

    pub fn set_var_maybe_int(&mut self, name: &str, val: String) -> Result<(), String> {
        if self.lookup(name).map_or(false, |v| v.integer) {
            let n = crate::arith::eval(&val, self)?;
            return self.set_var(name, n.to_string());
        }
        self.set_var(name, val)
    }

    pub fn set_elem(&mut self, name: &str, key: &str, idx: i64, val: String) -> Result<(), String> {
        let owned = self.resolve_ref(name).into_owned();
        let name = owned.as_str();
        if self.lookup(name).is_none() {
            self.globals.insert(name.to_string(), Var { val: Value::Arr(BTreeMap::new()), ..Var::new(String::new()) });
        }
        let v = self.lookup_mut(name).unwrap();
        if v.readonly {
            return Err(format!("{}: readonly variable", name));
        }
        v.unset = false;
        match &mut v.val {
            Value::Assoc(m) => {
                m.insert(key.to_string(), val);
            }
            Value::Arr(m) => {
                // a negative index counts from the end; before the first element it is an
                // error (bash: "a[-9]: bad array subscript"), never a write to element 0
                let i = if idx < 0 { m.keys().last().map_or(0, |k| *k as i64 + 1) + idx } else { idx };
                if i < 0 {
                    return Err(format!("{}[{}]: bad array subscript", name, idx));
                }
                m.insert(i as usize, val);
            }
            Value::Str(s) => {
                // a scalar is element 0 of a one-element array
                let i = if idx < 0 { 1 + idx } else { idx };
                if i < 0 {
                    return Err(format!("{}[{}]: bad array subscript", name, idx));
                }
                let mut m = BTreeMap::new();
                m.insert(0usize, std::mem::take(s));
                m.insert(i as usize, val);
                v.val = Value::Arr(m);
            }
        }
        Ok(())
    }

    pub fn set_array(&mut self, name: &str, vals: Vec<String>) -> Result<(), String> {
        let m: BTreeMap<usize, String> = vals.into_iter().enumerate().collect();
        if let Some(v) = self.lookup_mut(name) {
            if v.readonly {
                return Err(format!("{}: readonly variable", name));
            }
            v.unset = false;
            v.val = Value::Arr(m);
            return Ok(());
        }
        let name = self.resolve_ref(name).into_owned();
        self.globals.insert(name, Var { val: Value::Arr(m), ..Var::new(String::new()) });
        Ok(())
    }

    pub fn unset_var(&mut self, name: &str) -> Result<(), String> {
        let owned = self.resolve_ref(name).into_owned();
        let name = owned.as_str();
        for f in self.locals.iter_mut().rev() {
            if let Some(v) = f.get_mut(name) {
                if v.readonly {
                    return Err(format!("{}: cannot unset: readonly variable", name));
                }
                v.unset = true;
                v.val = Value::Str(String::new());
                return Ok(());
            }
        }
        if let Some(v) = self.globals.get(name) {
            if v.readonly {
                return Err(format!("{}: cannot unset: readonly variable", name));
            }
        }
        self.globals.remove(name);
        Ok(())
    }

    pub fn declare_local(&mut self, name: &str) {
        if let Some(f) = self.locals.last_mut() {
            f.entry(name.to_string()).or_insert(Var { unset: true, ..Var::new(String::new()) });
        }
    }

    pub fn is_c_locale(&self, temps: &[(String, String)]) -> bool {
        let lookup = |k: &str| -> Option<String> {
            if let Some((_, v)) = temps.iter().rev().find(|(tk, _)| tk == k) {
                return Some(v.clone());
            }
            for f in self.locals.iter().rev() {
                if let Some(v) = f.get(k) {
                    return if v.exported { v.scalar() } else { None };
                }
            }
            self.globals.get(k).filter(|v| v.exported).and_then(|v| v.scalar())
        };
        for k in ["LC_ALL", "LC_CTYPE", "LANG"] {
            if let Some(v) = lookup(k) {
                if !v.is_empty() {
                    return crate::applets::text::is_c_locale_val(Some(v.as_str()));
                }
            }
        }
        false
    }

    pub fn export_env(&self) -> Vec<(String, String)> {
        let mut seen: HashMap<String, String> = HashMap::default();
        for (k, v) in self.globals.iter() {
            if v.exported {
                if let Some(s) = v.scalar() {
                    seen.insert(k.clone(), s);
                }
            }
        }
        for f in &self.locals {
            for (k, v) in f {
                if v.exported {
                    match v.scalar() {
                        Some(s) => {
                            seen.insert(k.clone(), s);
                        }
                        None => {
                            seen.remove(k);
                        }
                    }
                } else {
                    seen.remove(k);
                }
            }
        }
        if path::IS_WIN {
            if let Some(h) = seen.get_mut("HOME") {
                if h.starts_with('/') {
                    *h = path::to_native(h);
                }
            }
        }
        seen.into_iter().collect()
    }

    pub fn ifs(&self) -> String {
        self.get_str("IFS").unwrap_or_else(|| " \t\n".into())
    }

    /// Borrowed `IFS` view without allocating `" \t\n".to_string()` on every `read` step.
    pub fn ifs_str(&self) -> &str {
        match self.lookup("IFS") {
            Some(v) if !v.unset => match &v.val {
                Value::Str(s) => s.as_str(),
                Value::Arr(m) => m.get(&0).map(|s| s.as_str()).unwrap_or(""),
                Value::Assoc(m) => m.get("0").map(|s| s.as_str()).unwrap_or(""),
            },
            _ => " \t\n",
        }
    }

    pub fn set_cwd(&mut self, p: PathBuf) {
        let old = path::to_posix(&self.cwd);
        self.cwd = p;
        let _ = self.set_var("OLDPWD", old);
        let _ = self.set_var("PWD", path::to_posix(&self.cwd));
        if let Some(v) = self.globals.get_mut("OLDPWD") {
            v.exported = true;
        }
    }

    pub fn errmsg(&self, io: &Io, msg: &str) {
        let name = if self.arg0.is_empty() { "flash-sh" } else { &self.arg0 };
        if self.line > 0 {
            io.err(&format!("{}: line {}: {}\n", name, self.line, msg));
        } else {
            io.err(&format!("{}: {}\n", name, msg));
        }
    }

    pub fn flags_string(&self) -> String {
        let mut s = String::new();
        if self.opts.errexit {
            s.push('e');
        }
        s.push('h');
        if self.opts.nounset {
            s.push('u');
        }
        if self.opts.xtrace {
            s.push('x');
        }
        if self.opts.noglob {
            s.push('f');
        }
        s.push('B');
        s.push('c');
        s
    }

    // ------------------------------------------------------------ execution

    pub fn run_program(&mut self, prog: &Program, io: &Io) -> R<i32> {
        let mut st = self.status;
        let mut cur: Option<Io> = None;
        for item in &prog.items {
            let io_now = cur.as_ref().unwrap_or(io);
            if item.background {
                st = self.run_background(&item.cmd, io_now);
            } else {
                st = self.run_andor(&item.cmd, io_now)?;
            }
            self.status = st;
            if let Some(n) = EXEC_IO.with(|e| e.borrow_mut().take()) {
                cur = Some(n);
            }
        }
        Ok(st)
    }

    /// Run a script source string (used by -c, source, eval).
    pub fn run_source(&mut self, src: &str, io: &Io) -> R<i32> {
        match crate::parser::parse_script(src) {
            Ok(p) => self.run_program(&p, io),
            Err(e) => {
                let saved = self.line;
                self.line = e.line;
                self.errmsg(io, &e.msg);
                self.line = saved;
                Err(Flow::Exit(2))
            }
        }
    }

    fn run_background(&mut self, ao: &AndOr, io: &Io) -> i32 {
        let text = crate::jobs::andor_src(ao) + " &";
        // `cmd args &` with an external program / applet: start the process right here so $! is
        // its real PID (kill -0 $!, wait $!, ps all see the same number as in bash).
        if let Some(r) = self.try_bg_process(ao, io, &text) {
            return r;
        }
        let mut sub = self.subshell_clone();
        sub.opts.errexit = false;
        let id = sub.bashpid;
        let ao = ao.clone();
        let io2 = io.clone();
        let ctl = Arc::new(crate::jobs::JobCtl::default());
        let ctl2 = ctl.clone();
        // runs alongside this shell: never defer `read`'s hand-back on what it can reach; and
        // everything this shell printed so far must come out before the job's output
        flush_out();
        builtins::hand_off(io);
        let h = std::thread::spawn(move || {
            crate::jobs::set_current(Some(ctl2));
            let st = match sub.run_andor(&ao, &io2) {
                Ok(s) => s,
                Err(Flow::Exit(s)) | Err(Flow::Return(s)) => s,
                Err(_) => 0,
            };
            sub.status = st;
            let st = sub.run_exit_trap(&io2).unwrap_or(st);
            // the job is a subshell: `>(cmd)` it still holds (an `exec >(…)`) end with it
            crate::shell::run_outsubs_since(0, true);
            crate::builtins::settle_read_window();
            crate::shell::flush_out();
            st
        });
        self.jobs.lock().unwrap().add(id, crate::jobs::Kind::Thread(Some(h)), ctl, text);
        self.last_bg = Some(id);
        0
    }

    fn try_bg_process(&mut self, ao: &AndOr, io: &Io, text: &str) -> Option<i32> {
        if !ao.rest.is_empty() || ao.first.cmds.len() != 1 || ao.first.negate {
            return None;
        }
        let sc = match &ao.first.cmds[0] {
            Command::Simple(sc) => sc,
            _ => return None,
        };
        if !sc.decl_assigns.is_empty() || sc.words.is_empty() {
            return None;
        }
        // only when the command name is a plain word that is not a function / builtin
        let name = sc.words[0].as_plain()?;
        if self.funcs.contains_key(&name) || builtins::is_builtin(&name) || name == "timeout" || name.contains('=') {
            return None;
        }
        if matches!(self.resolve_command(&name), Resolved::NotFound) {
            return None;
        }
        let argv = match self.expand_words(&sc.words, io) {
            Ok(a) if !a.is_empty() => a,
            _ => return None,
        };
        let mut temps = vec![];
        for a in &sc.assigns {
            let v = match &a.value {
                AssignValue::Scalar(w) => self.expand_nosplit(w, io).ok()?,
                AssignValue::Array(ws) => self.expand_words(ws, io).ok()?.join(" "),
            };
            temps.push((a.name.clone(), v));
        }
        let io2 = match self.apply_redirs(&sc.redirs, io) {
            Ok(x) => x,
            Err(e) => {
                self.errmsg(io, &e);
                return Some(1);
            }
        };
        let mut cmd = match self.build_command(&argv, &temps) {
            Ok(c) => c,
            Err(_) => return None,
        };
        match spawn_with_io(&mut cmd, &io2) {
            Ok(c) => {
                let pid = c.id();
                let ctl = Arc::new(crate::jobs::JobCtl::default());
                self.jobs.lock().unwrap().add(pid, crate::jobs::Kind::Child(c), ctl, text.to_string());
                self.last_bg = Some(pid);
                Some(0)
            }
            Err(_) => None,
        }
    }

    /// `wait` / `wait ID...` / `wait -n`: returns the status bash would.
    pub fn wait_jobs(&mut self, which: Option<u32>) -> i32 {
        crate::shell::flush_out();
        match which {
            None => {
                loop {
                    let e = {
                        let mut j = self.jobs.lock().unwrap();
                        if j.list.is_empty() {
                            return 0;
                        }
                        j.list.remove(0)
                    };
                    let mut e = e;
                    e.finish();
                }
            }
            Some(id) => self.wait_spec(&id.to_string()).unwrap_or(127),
        }
    }

    /// Wait for one job given as pid or %spec. None = not a child of this shell.
    pub fn wait_spec(&mut self, spec: &str) -> Option<i32> {
        crate::shell::flush_out();
        let e = {
            let mut j = self.jobs.lock().unwrap();
            let i = j.find(spec)?;
            j.list.remove(i)
        };
        let mut e = e;
        Some(e.finish())
    }

    /// `wait -n`: the next job to finish. None = no jobs.
    pub fn wait_any(&mut self) -> Option<i32> {
        crate::shell::flush_out();
        loop {
            {
                let mut j = self.jobs.lock().unwrap();
                if j.list.is_empty() {
                    return None;
                }
                for i in 0..j.list.len() {
                    if j.list[i].poll() {
                        let e = j.list.remove(i);
                        return e.status;
                    }
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
    }

    pub fn run_andor(&mut self, ao: &AndOr, io: &Io) -> R<i32> {
        let n = ao.rest.len();
        let mut st = if n > 0 { self.in_cond(|s| s.run_pipeline(&ao.first, io))? } else { self.run_pipeline(&ao.first, io)? };
        for (i, (op, pl)) in ao.rest.iter().enumerate() {
            let go = match op {
                AndOrOp::And => st == 0,
                AndOrOp::Or => st != 0,
            };
            if go {
                st = if i == n - 1 { self.run_pipeline(pl, io)? } else { self.in_cond(|s| s.run_pipeline(pl, io))? };
            }
            self.status = st;
        }
        Ok(st)
    }

    pub fn in_cond<T>(&mut self, f: impl FnOnce(&mut Shell) -> R<T>) -> R<T> {
        self.cond_depth += 1;
        let r = f(self);
        self.cond_depth -= 1;
        r
    }

    fn check_errexit(&self, st: i32) -> R<()> {
        if st != 0 && self.opts.errexit && self.cond_depth == 0 {
            return Err(Flow::Exit(st));
        }
        Ok(())
    }

    pub fn run_pipeline(&mut self, pl: &Pipeline, io: &Io) -> R<i32> {
        if let Some(posix) = pl.time {
            // `time pipeline`: like bash, report on the shell's stderr after the pipeline ends
            let t0 = std::time::Instant::now();
            let c0 = cpu_times();
            let inner = Pipeline { negate: pl.negate, cmds: pl.cmds.clone(), time: None };
            let r = self.run_pipeline(&inner, io);
            let real = t0.elapsed().as_secs_f64();
            let c1 = cpu_times();
            let fmt = match self.get_str("TIMEFORMAT") {
                Some(f) if !posix => f,
                _ if posix => "real %2R\nuser %2U\nsys %2S".to_string(),
                _ => "\nreal\t%3lR\nuser\t%3lU\nsys\t%3lS".to_string(),
            };
            if !fmt.is_empty() {
                flush_out();
                let txt = format_times(&fmt, real, (c1.0 - c0.0).max(0.0), (c1.1 - c0.1).max(0.0));
                io.err(&(txt + "\n"));
            }
            return r;
        }
        let st = if pl.cmds.len() == 1 {
            if pl.negate {
                self.in_cond(|s| s.run_command(&pl.cmds[0], io))?
            } else {
                self.run_command(&pl.cmds[0], io)?
            }
        } else {
            let (st, all) = self.run_multi_pipeline(&pl.cmds, io);
            self.set_pipestatus(&all);
            st
        };
        if pl.cmds.len() == 1 {
            self.set_pipestatus(&[st]);
        }
        let st = if pl.negate { (st == 0) as i32 } else { st };
        self.status = st;
        if !pl.negate {
            if st != 0 && self.cond_depth == 0 && !self.in_trap && self.traps.contains_key("ERR") && (self.func_names.is_empty() || self.opts.errtrace) {
                self.run_trap("ERR", io)?;
            }
            self.check_errexit(st)?;
        }
        Ok(st)
    }

    /// $PIPESTATUS (r4). Only rewritten when it changes, so plain loops pay nothing.
    fn set_pipestatus(&mut self, v: &[i32]) {
        // Same shape as last time (a plain 0..n array): rewrite only the changed elements in
        // place, no new map, keys or strings. Anything unusual falls through to a fresh array.
        if let Some(Var { val: Value::Arr(m), unset: false, readonly: false, exported: false, integer: false, nref: false }) =
            self.globals.get_mut("PIPESTATUS")
        {
            if m.len() == v.len() && m.keys().enumerate().all(|(j, i)| *i == j) {
                use std::fmt::Write as _;
                for (a, b) in m.values_mut().zip(v) {
                    if a.parse::<i32>().ok() != Some(*b) {
                        a.clear();
                        let _ = write!(a, "{}", b);
                    }
                }
                return;
            }
        }
        let m: BTreeMap<usize, String> = v.iter().enumerate().map(|(i, s)| (i, s.to_string())).collect();
        self.globals.insert("PIPESTATUS".into(), Var { val: Value::Arr(m), ..Var::new(String::new()) });
    }

    /// True if a `Word` can be expanded without mutating shell state, running commands, or
    /// triggering `nounset` errors. Used to skip `subshell_clone()` for pure applet pipeline stages.
    fn is_pure_pipeline_word(&self, w: &Word) -> bool {
        fn pure_part(p: &WordPart, nounset: bool) -> bool {
            match p {
                WordPart::Lit(_) | WordPart::SQ(_) | WordPart::Tilde(_) => true,
                WordPart::DQ(parts) => parts.iter().all(|x| pure_part(x, nounset)),
                WordPart::Param(pe) => {
                    !nounset
                        && pe.name != "RANDOM"
                        && matches!(pe.op, ParamOp::Plain | ParamOp::Length)
                        && matches!(pe.sub, Subscript::None | Subscript::At | Subscript::Star)
                }
                WordPart::CmdSub(_) | WordPart::ProcSub(_, _) | WordPart::Arith(_) => false,
            }
        }
        w.parts.iter().all(|p| pure_part(p, self.opts.nounset))
    }

    /// Try to prepare a pipeline stage as a stateless in-process applet (avoids deep-cloning
    /// `Shell` env/funcs/aliases/traps). Returns `Ok(Some((argv, tz)))` if eligible,
    /// `Ok(None)` to use full subshell execution, or `Err(status)` if word expansion failed
    /// (e.g. `failglob`, preventing duplicate error messages on fallback).
    fn try_prepare_fast_stage(&mut self, cmd: &Command, io: &Io) -> Result<Option<(Vec<String>, Option<String>)>, i32> {
        if !crate::fast::enabled() || self.opts.xtrace {
            return Ok(None);
        }
        let Command::Simple(sc) = cmd else { return Ok(None) };
        if !sc.redirs.is_empty() || !sc.assigns.is_empty() || sc.words.is_empty() {
            return Ok(None);
        }
        if !sc.words.iter().all(|w| self.is_pure_pipeline_word(w)) {
            return Ok(None);
        }
        let argv = match self.expand_words(&sc.words, io) {
            Ok(v) => v,
            Err(Flow::Exit(s)) | Err(Flow::Return(s)) => return Err(s),
            Err(_) => return Err(1),
        };
        let Some(name) = argv.first() else { return Ok(None) };
        if self.funcs.contains_key(name) || builtins::is_builtin(name) {
            return Ok(None);
        }
        if !applets::has(name) || !matches!(self.resolve_command(name), Resolved::Applet(_)) {
            return Ok(None);
        }
        if dev_special_enabled() && argv[1..].iter().any(|a| dev_kind(a).is_some()) {
            return Ok(None);
        }
        if !crate::fast::is_stateless_applet(name, &argv[1..]) {
            return Ok(None);
        }
        let tz = if name == "date" {
            self.get_str("TZ")
        } else if name == "wc" && self.is_c_locale(&[]) {
            Some("C".to_string())
        } else {
            None
        };
        Ok(Some((argv, tz)))
    }

    fn run_multi_pipeline(&mut self, cmds: &[Command], io: &Io) -> (i32, Vec<i32>) {
        enum StageWait {
            Thread(std::thread::JoinHandle<i32>),
            Done(i32),
        }
        flush_out();
        let n = cmds.len();
        let mut handles: Vec<StageWait> = vec![];
        let lastpipe = self.opts.misc_shopt.iter().any(|x| x == "lastpipe=on");
        let mut last_here: Option<i32> = None;
        // the stages run at the same time (see builtins::Window: deferred `read` hand-back)
        builtins::hand_off_pipeline(io);
        let mut next_in: Option<Fd> = io.fds[0].clone();
        for (i, cmd) in cmds.iter().enumerate() {
            let mut io2 = io.clone();
            io2.fds[0] = next_in.take();
            if i < n - 1 {
                match make_pipe() {
                    Ok((r, w)) => {
                        io2.fds[1] = Some(Arc::new(w));
                        let r = Arc::new(r);
                        builtins::register_owned(&r);
                        next_in = Some(r);
                    }
                    Err(e) => {
                        self.errmsg(io, &format!("pipe: {}", e));
                        return (1, vec![1]);
                    }
                }
            }
            if i == n - 1 && lastpipe {
                // shopt -s lastpipe: the last command runs in this shell (`... | read x` keeps x)
                let r = self.run_command(cmd, &io2);
                flush_out();
                drop(io2);
                last_here = Some(match r {
                    Ok(s) => s,
                    Err(Flow::Exit(s)) | Err(Flow::Return(s)) => s,
                    Err(_) => 0,
                });
                break;
            }
            // Fast path: pure stateless in-process applet stages skip cloning `Shell` (env/funcs/traps).
            // The final stage also runs directly on the current thread (avoiding an extra OS thread).
            match self.try_prepare_fast_stage(cmd, &io2) {
                Ok(Some((argv, tz))) => {
                    if i == n - 1 {
                        let st = crate::fast::try_run_stateless(&argv, &self.cwd, tz.as_deref(), &io2).unwrap_or(1);
                        flush_out();
                        drop(io2);
                        last_here = Some(st);
                        break;
                    }
                    let cwd = self.cwd.clone();
                    let ctl = crate::jobs::current();
                    handles.push(StageWait::Thread(std::thread::spawn(move || {
                        crate::jobs::set_current(ctl);
                        let st = crate::fast::try_run_stateless(&argv, &cwd, tz.as_deref(), &io2).unwrap_or(1);
                        crate::shell::flush_out();
                        drop(io2);
                        st
                    })));
                    continue;
                }
                Err(st) => {
                    flush_out();
                    drop(io2);
                    if i == n - 1 {
                        last_here = Some(st);
                        break;
                    }
                    handles.push(StageWait::Done(st));
                    continue;
                }
                Ok(None) => {}
            }
            let mut sub = self.subshell_clone();
            sub.paren_sub = false;
            let cmd = cmd.clone();
            let ctl = crate::jobs::current();
            handles.push(StageWait::Thread(std::thread::spawn(move || {
                crate::jobs::set_current(ctl);
                let r = sub.run_command(&cmd, &io2);
                let st = match r {
                    Ok(s) => s,
                    Err(Flow::Exit(s)) | Err(Flow::Return(s)) => s,
                    Err(_) => 0,
                };
                // the stage is a subshell: an EXIT trap set inside it runs when it ends
                sub.status = st;
                let st = sub.run_exit_trap(&io2).unwrap_or(st);
                // and so do the `>(cmd)` it still has (an `exec >(…)` in it)
                crate::shell::run_outsubs_since(0, true);
                crate::builtins::settle_read_window();
                crate::shell::flush_out();
                drop(io2);
                st
            })));
        }
        drop(next_in);
        let mut statuses = vec![];
        for h in handles {
            statuses.push(match h {
                StageWait::Thread(jh) => jh.join().unwrap_or(1),
                StageWait::Done(s) => s,
            });
        }
        if let Some(s) = last_here {
            statuses.push(s);
        }
        let st = if self.opts.pipefail {
            statuses.iter().rev().find(|&&s| s != 0).copied().unwrap_or(0)
        } else {
            *statuses.last().unwrap_or(&0)
        };
        (st, statuses)
    }

    pub fn run_command(&mut self, cmd: &Command, io: &Io) -> R<i32> {
        if let Some(sig) = crate::jobs::cancelled() {
            return Err(Flow::Exit(128 + sig));
        }
        if PIPE_BROKEN.with(|b| b.get()) {
            return Err(Flow::Exit(141));
        }
        // `>(cmd)` expanded while this command runs: cmd reads the file once the command is done
        let mark = outsub_mark();
        let r = match cmd {
            Command::Simple(sc) => self.run_simple(sc, io),
            Command::FuncDef(name, body) => {
                self.funcs.insert(name.clone(), body.clone());
                Ok(0)
            }
            Command::Compound(c, redirs) => {
                let io2 = match self.apply_redirs_cow(redirs, io) {
                    Ok(x) => x,
                    Err(e) => {
                        self.errmsg(io, &e);
                        return Ok(1);
                    }
                };
                let r = self.run_compound(c, &io2);
                drop(io2);
                // a subshell's own `exec >(…)` ends with it
                run_outsubs_since(mark, matches!(c, Compound::Subshell(_)));
                r
            }
        };
        if let Command::Simple(sc) = cmd {
            if is_bare_exec(sc) {
                persist_outsubs_since(mark);
            } else {
                run_outsubs_since(mark, false);
            }
        }
        r
    }

    fn run_compound(&mut self, c: &Compound, io: &Io) -> R<i32> {
        match c {
            Compound::Brace(p) => self.run_program(p, io),
            Compound::Subshell(p) => {
                let mut sub = self.subshell_clone();
                sub.paren_sub = true;
                let r = sub.run_program(p, io);
                let st = match r {
                    Ok(s) => s,
                    Err(Flow::Exit(s)) => s,
                    Err(Flow::Return(s)) => s,
                    Err(_) => 0,
                };
                sub.status = st;
                let st = sub.run_exit_trap(io).unwrap_or(st);
                flush_out();
                Ok(st)
            }
            Compound::If(arms, els) => {
                for (cond, body) in arms {
                    let st = self.in_cond(|s| s.run_program(cond, io))?;
                    if st == 0 {
                        return self.run_program(body, io);
                    }
                }
                match els {
                    Some(b) => self.run_program(b, io),
                    None => Ok(0),
                }
            }
            Compound::While(cond, body, until) => {
                let mut st = 0;
                self.loop_depth += 1;
                let r = (|| -> R<i32> {
                    loop {
                        let c = self.in_cond(|s| s.run_program(cond, io))?;
                        if (c == 0) == *until {
                            break;
                        }
                        match self.run_program(body, io) {
                            Ok(s) => st = s,
                            Err(Flow::Break(n)) => {
                                if n > 1 {
                                    return Err(Flow::Break(n - 1));
                                }
                                break;
                            }
                            Err(Flow::Continue(n)) => {
                                if n > 1 {
                                    return Err(Flow::Continue(n - 1));
                                }
                            }
                            Err(e) => return Err(e),
                        }
                    }
                    Ok(st)
                })();
                self.loop_depth -= 1;
                let st = r?;
                Ok(st)
            }
            Compound::For(var, items, body) => {
                let list: Vec<String> = match items {
                    Some(ws) => self.expand_words(ws, io)?,
                    None => self.pos.clone(),
                };
                let mut st = 0;
                self.loop_depth += 1;
                let r = (|| -> R<i32> {
                    for it in list {
                        if let Err(e) = self.set_var(var, it) {
                            self.errmsg(io, &e);
                            return Ok(1);
                        }
                        match self.run_program(body, io) {
                            Ok(s) => st = s,
                            Err(Flow::Break(n)) => {
                                if n > 1 {
                                    return Err(Flow::Break(n - 1));
                                }
                                break;
                            }
                            Err(Flow::Continue(n)) => {
                                if n > 1 {
                                    return Err(Flow::Continue(n - 1));
                                }
                            }
                            Err(e) => return Err(e),
                        }
                    }
                    Ok(st)
                })();
                self.loop_depth -= 1;
                r
            }
            Compound::ArithFor(init, cond, step, body, line) => {
                self.line = *line;
                let mut st = 0;
                if self.arith_cmd(init, io)?.is_none() {
                    return Ok(1);
                }
                self.loop_depth += 1;
                let r = (|| -> R<i32> {
                    loop {
                        let empty = cond.parts.is_empty();
                        if !empty {
                            match self.arith_cmd(cond, io)? {
                                Some(0) => break,
                                Some(_) => {}
                                None => return Ok(1),
                            }
                        }
                        match self.run_program(body, io) {
                            Ok(s) => st = s,
                            Err(Flow::Break(n)) => {
                                if n > 1 {
                                    return Err(Flow::Break(n - 1));
                                }
                                break;
                            }
                            Err(Flow::Continue(n)) => {
                                if n > 1 {
                                    return Err(Flow::Continue(n - 1));
                                }
                            }
                            Err(e) => return Err(e),
                        }
                        if self.arith_cmd(step, io)?.is_none() {
                            return Ok(1);
                        }
                    }
                    Ok(st)
                })();
                self.loop_depth -= 1;
                r
            }
            Compound::Case(word, arms) => {
                let subject = self.expand_nosplit(word, io)?;
                let mut i = 0;
                let mut fall = false;
                let mut st = 0;
                while i < arms.len() {
                    let (pats, body, term) = &arms[i];
                    let mut hit = fall;
                    if !hit {
                        for p in pats {
                            let mut pat = self.expand_pattern(p, io)?;
                            pat.nocase = self.opts.nocasematch;
                            if pat.matches(&subject) {
                                hit = true;
                                break;
                            }
                        }
                    }
                    if hit {
                        st = self.run_program(body, io)?;
                        match term {
                            CaseTerm::Break => return Ok(st),
                            CaseTerm::Fallthrough => fall = true,
                            CaseTerm::Continue => fall = false,
                        }
                    }
                    i += 1;
                }
                Ok(st)
            }
            Compound::Cond(e, line) => {
                self.line = *line;
                if self.opts.xtrace {
                    io.err("+ [[ ... ]]\n");
                }
                let r = self.eval_cond(e, io)?;
                Ok(match r {
                    Some(true) => 0,
                    Some(false) => 1,
                    None => 2,
                })
            }
            Compound::Arith(w, line) => Ok({
                self.line = *line;
                match self.arith_cmd(w, io)? {
                    Some(v) if v != 0 => 0,
                    _ => 1,
                }
            }),
        }
    }

    /// The `(( ))` command and the three parts of `for (( ; ; ))`: like bash, an evaluation
    /// error there (readonly variable, division by 0, bad syntax) prints the message and
    /// makes the command fail with status 1 (`None`) instead of ending the script. An
    /// expansion error, and `set -u` on an unset name, still go the fatal way as before.
    pub fn arith_cmd(&mut self, w: &Word, io: &Io) -> R<Option<i64>> {
        let owned;
        let s: &str = match w.parts.as_slice() {
            [WordPart::Lit(t)] => t.as_str(),
            _ => {
                owned = self.expand_nosplit(w, io)?;
                &owned
            }
        };
        match crate::arith::eval(s, self) {
            Ok(v) => Ok(Some(v)),
            Err(e) => {
                // bash: `((: 1/0 : division by 0 (...)`; a readonly name is reported bare
                if crate::arith::is_expr_err(&e) {
                    self.errmsg(io, &format!("((: {}", e));
                } else {
                    self.errmsg(io, &e);
                }
                if crate::arith::is_unbound(&e) {
                    Err(Flow::Exit(self.fatal_status()))
                } else {
                    Ok(None)
                }
            }
        }
    }

    pub fn arith_word(&mut self, w: &Word, io: &Io) -> R<i64> {
        // `(( i < 10 ))`: plain text needs no expansion - evaluate it in place, no copy
        let owned;
        let s: &str = match w.parts.as_slice() {
            [WordPart::Lit(t)] => t.as_str(),
            _ => {
                owned = self.expand_nosplit(w, io)?;
                &owned
            }
        };
        match crate::arith::eval(s, self) {
            Ok(v) => Ok(v),
            Err(e) => {
                self.errmsg(io, &e);
                // `set -u` and an unset name: like any unbound expansion (127 for -c, 1 for a
                // script file); other arithmetic errors end the command / script with 1
                if crate::arith::is_unbound(&e) {
                    Err(Flow::Exit(self.fatal_status()))
                } else {
                    Err(Flow::Exit(1))
                }
            }
        }
    }

    /// `[[ a -eq b ]]` operand: an arithmetic error prints `[[: ...` and makes this comparison
    /// false (bash: `[[ 1/0 -eq 1 || 1 -eq 1 ]]` is true, `[[ ! 1/0 -eq 1 ]]` too).
    fn cond_arith(&mut self, s: &str, io: &Io) -> R<Option<i64>> {
        if let Some(n) = crate::arith::plain_int(s) {
            return Ok(Some(n));
        }
        match crate::arith::eval(s, self) {
            Ok(v) => Ok(Some(v)),
            Err(e) => {
                if crate::arith::is_expr_err(&e) {
                    self.errmsg(io, &format!("[[: {}", e));
                } else {
                    self.errmsg(io, &e);
                }
                if crate::arith::is_unbound(&e) {
                    return Err(Flow::Exit(self.fatal_status()));
                }
                Ok(None)
            }
        }
    }

    fn eval_cond(&mut self, e: &CondExpr, io: &Io) -> R<Option<bool>> {
        Ok(Some(match e {
            CondExpr::And(a, b) => self.eval_cond(a, io)? == Some(true) && self.eval_cond(b, io)? == Some(true),
            CondExpr::Or(a, b) => self.eval_cond(a, io)? == Some(true) || self.eval_cond(b, io)? == Some(true),
            CondExpr::Not(a) => self.eval_cond(a, io)? != Some(true),
            CondExpr::Word(w) => !self.expand_nosplit(w, io)?.is_empty(),
            CondExpr::Unary(op, w) => {
                let v = self.expand_nosplit(w, io)?;
                if op == "-v" {
                    return Ok(Some(self.var_test_set(&v, io)?));
                }
                builtins::test_unary(self, op, &v)
            }
            CondExpr::Binary(op, a, b) => {
                let l = self.expand_nosplit(a, io)?;
                match op.as_str() {
                    "==" | "=" | "!=" => {
                        let mut pat = self.expand_pattern(b, io)?;
                        pat.nocase = self.opts.nocasematch;
                        let m = pat.matches(&l);
                        if op == "!=" {
                            !m
                        } else {
                            m
                        }
                    }
                    "=~" => {
                        let re_src = self.expand_regex(b, io)?;
                        let re_src = if self.opts.nocasematch { format!("(?i){}", re_src) } else { re_src };
                        match regex::Regex::new(&crate::applets::grep::ere_to_rust(&re_src)) {
                            Ok(re) => {
                                let caps = re.captures(&l);
                                match caps {
                                    Some(c) => {
                                        let v: Vec<String> =
                                            (0..c.len()).map(|i| c.get(i).map_or(String::new(), |m| m.as_str().to_string())).collect();
                                        let _ = self.set_array("BASH_REMATCH", v);
                                        true
                                    }
                                    None => {
                                        let _ = self.set_array("BASH_REMATCH", vec![]);
                                        false
                                    }
                                }
                            }
                            Err(_) => return Ok(None),
                        }
                    }
                    "<" => l < self.expand_nosplit(b, io)?,
                    ">" => l > self.expand_nosplit(b, io)?,
                    _ => {
                        let r = self.expand_nosplit(b, io)?;
                        if matches!(op.as_str(), "-eq" | "-ne" | "-lt" | "-le" | "-gt" | "-ge") {
                            // operands that are already plain decimal numbers skip the arithmetic evaluator
                            let Some(li) = self.cond_arith(&l, io)? else { return Ok(Some(false)) };
                            let Some(ri) = self.cond_arith(&r, io)? else { return Ok(Some(false)) };
                            match op.as_str() {
                                "-eq" => li == ri,
                                "-ne" => li != ri,
                                "-lt" => li < ri,
                                "-le" => li <= ri,
                                "-gt" => li > ri,
                                _ => li >= ri,
                            }
                        } else {
                            match builtins::test_binary(self, op, &l, &r) {
                                Some(b) => b,
                                None => return Ok(None),
                            }
                        }
                    }
                }
            }
        }))
    }

    /// `[[ -v NAME ]]` / `test -v NAME`. Like bash, an element's subscript is arithmetic on
    /// its text (no `$` expansion; an associative array's key is the text): an arithmetic error
    /// is printed and ends the script with status 1, an index before the first element prints
    /// "NAME: bad array subscript" and is false. No default index is ever substituted.
    pub fn var_test_set(&mut self, v: &str, io: &Io) -> R<bool> {
        if !v.contains('[') {
            return Ok(self.is_set(v));
        }
        let (name, key) = match crate::expand::split_subscripted(v) {
            Some(x) => x,
            None => return Ok(false),
        };
        let val = match self.lookup(name) {
            Some(x) if !x.unset => x.val.clone(),
            _ => return Ok(false),
        };
        if let Value::Assoc(m) = &val {
            return Ok(match key {
                "@" | "*" => !m.is_empty(),
                _ => m.contains_key(key),
            });
        }
        // a scalar is element 0 only; bash rejects a negative index on it
        let len = match &val {
            Value::Arr(m) => m.keys().last().map_or(0, |k| *k as i64 + 1),
            _ => 0,
        };
        match key {
            "" => return Ok(false),
            "@" | "*" => {
                return Ok(match &val {
                    Value::Arr(m) => !m.is_empty(),
                    _ => true,
                })
            }
            _ => {}
        }
        let idx = match crate::arith::eval(key, self) {
            Ok(i) => i,
            Err(e) => {
                self.errmsg(io, &e);
                if crate::arith::is_unbound(&e) {
                    return Err(Flow::Exit(self.fatal_status()));
                }
                return Err(Flow::Exit(1));
            }
        };
        let i = if idx < 0 { len + idx } else { idx };
        if i < 0 {
            self.errmsg(io, &format!("{}: bad array subscript", name));
            return Ok(false);
        }
        Ok(match &val {
            Value::Arr(m) => m.contains_key(&(i as usize)),
            _ => i == 0,
        })
    }

    // ------------------------------------------------------- simple commands

    fn run_simple(&mut self, sc: &SimpleCmd, io: &Io) -> R<i32> {
        self.line = sc.line;
        if !self.traps.is_empty() && !self.in_trap && self.traps.contains_key("DEBUG") {
            self.run_trap("DEBUG", io)?;
        }
        if !sc.decl_assigns.is_empty() {
            // perf: `local a=$1 b=x` inside a function (plain scalar assignments only, no options,
            // no redirections) - the same steps `declare` takes, without building its argument list.
            if matches!(sc.words[0].parts.as_slice(), [WordPart::Lit(t)] if t == "local")
                && !self.func_names.is_empty()
                && sc.redirs.is_empty()
                && !self.opts.xtrace
                && sc.decl_assigns.len() + 1 == sc.words.len()
                && sc.decl_assigns.iter().all(|(_, a)| a.index.is_none() && matches!(a.value, AssignValue::Scalar(_)))
                && !self.funcs.contains_key("local")
            {
                let mut st = 0;
                for (_, a) in &sc.decl_assigns {
                    let exists_here = self.locals.last().map_or(false, |f| f.contains_key(&a.name));
                    if !exists_here {
                        self.declare_local(&a.name);
                    }
                    if self.lookup(&a.name).map_or(false, |v| v.readonly) {
                        self.errmsg(io, &format!("{}: readonly variable", a.name));
                        st = 1;
                        continue;
                    }
                    if let Err(e) = self.do_assign(a, io, false)? {
                        if crate::arith::is_expr_err(&e) {
                            self.errmsg(io, &format!("local: {}", e));
                            return Err(Flow::Exit(1));
                        }
                        self.errmsg(io, &e);
                        if crate::arith::is_unbound(&e) {
                            return Err(Flow::Exit(self.fatal_status()));
                        }
                        st = 1;
                    }
                }
                return Ok(st);
            }
            let first = self.expand_words(&sc.words[..1], io)?;
            if let Some(name) = first.first().cloned() {
                if matches!(name.as_str(), "local" | "declare" | "typeset" | "export" | "readonly") && !self.funcs.contains_key(&name) {
                    let io2 = match self.apply_redirs_cow(&sc.redirs, io) {
                        Ok(x) => x,
                        Err(e) => {
                            self.errmsg(io, &e);
                            return Ok(1);
                        }
                    };
                    let mut dargs = vec![];
                    for (i, w) in sc.words.iter().enumerate().skip(1) {
                        if let Some((_, a)) = sc.decl_assigns.iter().find(|(j, _)| *j == i) {
                            dargs.push(builtins::DeclArg::Assign(a.clone()));
                        } else {
                            for s in self.expand_words(std::slice::from_ref(w), io)? {
                                dargs.push(builtins::DeclArg::Word(s));
                            }
                        }
                    }
                    if self.opts.xtrace {
                        io2.err(&format!("+ {} ...\n", name));
                    }
                    return builtins::declare(self, &name, dargs, &io2);
                }
            }
        }
        let argv = self.expand_words(&sc.words, io)?;
        if argv.is_empty() {
            // assignments only (+ redirections). `$?` inside still reads the previous status.
            let subs_before = self.cmdsubs;
            let mut st = 0;
            for a in &sc.assigns {
                if let Err(e) = self.do_assign(a, io, false)? {
                    self.errmsg(io, &e);
                    if crate::arith::is_unbound(&e) {
                        return Err(Flow::Exit(self.fatal_status()));
                    }
                    // bash ends the script for these (`a[-9]=x`: "bad array subscript" too)
                    if e.contains("readonly") || crate::arith::is_expr_err(&e) || e.ends_with(": bad array subscript") {
                        return Err(Flow::Exit(1));
                    }
                    st = 1;
                }
            }
            if st == 0 && self.cmdsubs != subs_before {
                st = self.status;
            }
            if !sc.redirs.is_empty() {
                if let Err(e) = self.apply_redirs(&sc.redirs, io) {
                    self.errmsg(io, &e);
                    return Ok(1);
                }
            }
            if self.opts.xtrace && !sc.assigns.is_empty() {
                let mut t = String::from("+");
                for a in &sc.assigns {
                    t.push(' ');
                    t.push_str(&a.name);
                    t.push('=');
                    if let Some(v) = self.get_str(&a.name) {
                        t.push_str(&quote_for_trace(&v));
                    }
                }
                t.push('\n');
                io.err(&t);
            }
            return Ok(st);
        }
        let io2 = match self.apply_redirs_cow(&sc.redirs, io) {
            Ok(x) => x,
            Err(e) => {
                self.errmsg(io, &e);
                return Ok(1);
            }
        };
        let io2: &Io = &io2;
        if self.opts.xtrace {
            let t: Vec<String> = argv.iter().map(|a| quote_for_trace(a)).collect();
            io2.err(&format!("+ {}\n", t.join(" ")));
        }
        let name: &str = &argv[0];
        // reuse the buffer instead of a new String per command
        self.last_arg.clear();
        self.last_arg.push_str(argv.last().map_or("", |s| s.as_str()));
        // temporary assignments
        let mut temps: Vec<(String, String)> = vec![];
        for a in &sc.assigns {
            let v = match &a.value {
                AssignValue::Scalar(w) => self.expand_nosplit(w, io)?,
                AssignValue::Array(ws) => self.expand_words(ws, io)?.join(" "),
            };
            temps.push((a.name.clone(), v));
        }
        if let Some(body) = self.funcs.get(name).cloned() {
            return self.with_temps(&temps, |s| s.call_function(name, body, &argv, &io2));
        }
        if builtins::is_builtin(name) {
            if !builtins::keeps_read_window(name) {
                builtins::note_other_reader();
            }
            if name == "exec" {
                return self.exec_builtin(&argv, &temps, &io2, &sc.redirs);
            }
            let r = self.with_temps(&temps, |s| builtins::run(s, &argv, &io2));
            self.after_builtin(&io2)?;
            return r;
        }
        // anything from here on (applets, child processes) may read our files: `read`'s window goes
        builtins::note_other_reader();
        // `head -c 16 /dev/urandom` with an applet on Windows (no /dev there): the device file
        // argument becomes `-` and stdin a pipe fed with zeros / random bytes
        let mut dev_argv: Option<Vec<String>> = None;
        let mut dev_io: Option<Io> = None;
        if dev_special_enabled() && argv.len() > 1 && matches!(self.resolve_command(name), Resolved::Applet(_)) {
            let hits: Vec<usize> = (1..argv.len()).filter(|&i| dev_kind(&argv[i]).is_some()).collect();
            if hits.len() == 1 && !argv[1..].iter().any(|a| a == "-") {
                if let Some(f) = dev_pipe(dev_kind(&argv[hits[0]]).unwrap()) {
                    let mut io3 = io2.clone();
                    io3.fds[0] = Some(f);
                    let mut a = argv.to_vec();
                    a[hits[0]] = "-".to_string();
                    dev_io = Some(io3);
                    dev_argv = Some(a);
                }
            }
        }
        let argv: &[String] = dev_argv.as_deref().unwrap_or(&argv[..]);
        let io2: &Io = dev_io.as_ref().unwrap_or(io2);
        let name: &str = &argv[0];
        if name == "timeout" && matches!(self.resolve_command(name), Resolved::Applet(_)) {
            return Ok(crate::timeout::run(self, &argv, &temps, &io2));
        }
        if crate::fast::enabled()
            && temps.iter().all(|(k, _)| k.starts_with("LC_") || k == "LANG" || (name == "date" && k == "TZ"))
            && applets::has(name)
            && matches!(self.resolve_command(name), Resolved::Applet(_))
        {
            flush_out();
            if let Some(st) = crate::fast::try_run(self, &argv, &temps, &io2) {
                return Ok(st);
            }
        }
        self.run_external(&argv, &temps, &io2)
    }

    pub fn exec_builtin(&mut self, argv: &[String], temps: &[(String, String)], io2: &Io, _redirs: &[Redir]) -> R<i32> {
        if argv.len() == 1 {
            // `exec >file` : redirections become permanent. We cannot change the caller's Io
            // from here, so the top level handles this through self.exec_io.
            EXEC_IO.with(|e| *e.borrow_mut() = Some(io2.clone()));
            return Ok(0);
        }
        if builtins::is_builtin(&argv[1]) && matches!(self.resolve_command(&argv[1]), Resolved::NotFound) {
            let st = self.with_temps(temps, |s| builtins::run(s, &argv[1..], io2))?;
            return Err(Flow::Exit(st));
        }
        let st = self.run_external(&argv[1..], temps, io2)?;
        Err(Flow::Exit(st))
    }

    fn with_temps(&mut self, temps: &[(String, String)], f: impl FnOnce(&mut Shell) -> R<i32>) -> R<i32> {
        if temps.is_empty() {
            return f(self);
        }
        let mut frame = FRAME_POOL.with(|p| p.borrow_mut().pop()).unwrap_or_default();
        for (k, v) in temps {
            let mut var = Var::new(v.clone());
            var.exported = true;
            frame.insert(k.clone(), var);
        }
        self.locals.push(frame);
        let depth = self.locals.len();
        let r = f(self);
        if self.locals.len() >= depth {
            let mut f = self.locals.remove(depth - 1);
            if f.capacity() <= 64 {
                f.clear();
                FRAME_POOL.with(|p| {
                    let mut p = p.borrow_mut();
                    if p.len() < 16 {
                        p.push(f);
                    }
                });
            }
        }
        r
    }

    pub fn call_function(&mut self, name: &str, body: Arc<Command>, argv: &[String], io: &Io) -> R<i32> {
        let user_limit = self
            .get_str("FUNCNEST")
            .and_then(|s| s.trim().parse::<usize>().ok())
            .filter(|&n| n > 0);
        // Hard cap protects both the main stack (8 MiB on Windows GNU) and 2 MiB pipeline/test worker stacks.
        const HARD_MAX_NEST: usize = 200;
        let limit = user_limit.map(|n| n.min(HARD_MAX_NEST)).unwrap_or(HARD_MAX_NEST);
        if self.func_names.len() >= limit {
            self.errmsg(io, &format!("{}: maximum function nesting level exceeded ({})", name, limit));
            return Err(Flow::Exit(1));
        }
        let saved = std::mem::replace(&mut self.pos, argv[1..].to_vec());
        // reuse an emptied local-variable table (keeps its allocation) instead of a new one per call
        let frame = FRAME_POOL.with(|p| p.borrow_mut().pop()).unwrap_or_default();
        self.locals.push(frame);
        self.func_names.push(name.to_string());
        let saved_loop = std::mem::replace(&mut self.loop_depth, 0);
        let r = self.run_command(&body, io);
        if self.traps.contains_key("RETURN") && !self.in_trap {
            if let Err(e) = self.run_trap("RETURN", io) {
                self.loop_depth = saved_loop;
                self.func_names.pop();
                self.locals.pop();
                self.pos = saved;
                return Err(e);
            }
        }
        self.loop_depth = saved_loop;
        self.func_names.pop();
        if let Some(mut f) = self.locals.pop() {
            if f.capacity() <= 64 {
                f.clear();
                FRAME_POOL.with(|p| {
                    let mut p = p.borrow_mut();
                    if p.len() < 16 {
                        p.push(f);
                    }
                });
            }
        }
        self.pos = saved;
        match r {
            Ok(s) => Ok(s),
            Err(Flow::Return(s)) => {
                self.status = s;
                Ok(s)
            }
            Err(Flow::Break(_)) | Err(Flow::Continue(_)) => Ok(0),
            Err(e) => Err(e),
        }
    }

    pub fn resolve_command(&self, name: &str) -> Resolved {
        let has_sep = name.contains('/') || (path::IS_WIN && name.contains('\\'));
        if has_sep {
            let p = path::resolve(&self.cwd, name);
            if let Some(f) = find_exe_variant(&p, self) {
                return Resolved::Path(f);
            }
            return Resolved::NotFound;
        }
        if applets::has(name) && !applets::path_first(name) && std::env::var_os("FLASH_SH_NO_APPLETS").is_none() {
            return Resolved::Applet(name.to_string());
        }
        if self_shell(name) {
            return Resolved::SelfShell;
        }
        let pathv = self.get_str("PATH").unwrap_or_default();
        // Remembered lookups (like bash's `hash`): a PATH search costs one file-system probe per
        // directory and per PATHEXT extension, hundreds on Windows. A hit is re-checked with a
        // single probe; the table is dropped when PATH (or, for relative entries, the cwd) changes.
        if let Some(p) = cmd_cache_get(&pathv, &self.cwd, name) {
            return Resolved::Path(p);
        }
        for dir in split_path_list(&pathv) {
            if dir.is_empty() {
                continue;
            }
            let d = path::resolve(&self.cwd, &dir);
            if let Some(f) = find_exe_variant(&d.join(name), self) {
                cmd_cache_put(&pathv, &self.cwd, name, &f);
                return Resolved::Path(f);
            }
        }
        if applets::has(name) {
            return Resolved::Applet(name.to_string());
        }
        if (name == "sh" || name == "bash") && std::env::var("FLASH_SH_SELF_SH").as_deref() != Ok("0") {
            return Resolved::SelfShell;
        }
        Resolved::NotFound
    }

    /// Every PATH entry that has an executable `name` (for `type -a` / `which -a`).
    pub fn all_path_hits(&self, name: &str) -> Vec<PathBuf> {
        let pathv = self.get_str("PATH").unwrap_or_default();
        let mut v: Vec<PathBuf> = vec![];
        for dir in split_path_list(&pathv) {
            if dir.is_empty() {
                continue;
            }
            let d = path::resolve(&self.cwd, &dir);
            if let Some(f) = find_exe_variant(&d.join(name), self) {
                if !v.contains(&f) {
                    v.push(f);
                }
            }
        }
        v
    }

    /// build_command, but `bash` in argv[0] always means this flash-sh (used by `timeout` to run builtins)
    pub fn build_self_or_command(&self, argv: &[String], temps: &[(String, String)]) -> Result<std::process::Command, (i32, String)> {
        if argv.len() > 3 && argv[0] == "bash" && argv[1] == "-c" && argv[2] == "\"$@\"" && argv[3] == "flash-sh" {
            return self.build_resolved(argv, temps, Resolved::SelfShell);
        }
        self.build_command(argv, temps)
    }

    pub fn build_command(&self, argv: &[String], temps: &[(String, String)]) -> Result<std::process::Command, (i32, String)> {
        self.build_resolved(argv, temps, self.resolve_command(&argv[0]))
    }

    fn build_resolved(&self, argv: &[String], temps: &[(String, String)], resolved: Resolved) -> Result<std::process::Command, (i32, String)> {
        let name = &argv[0];
        let is_applet = matches!(resolved, Resolved::Applet(_));
        let mut cmd = match resolved {
            Resolved::NotFound => {
                let has_sep = name.contains('/') || (path::IS_WIN && name.contains('\\'));
                if has_sep {
                    let full = path::resolve(&self.cwd, name);
                    if full.is_dir() {
                        return Err((126, format!("{}: Is a directory", name)));
                    }
                    if full.is_file() {
                        return Err((126, format!("{}: Permission denied", name)));
                    }
                    return Err((127, format!("{}: No such file or directory", name)));
                }
                return Err((127, format!("{}: command not found", name)));
            }
            Resolved::Applet(a) => {
                let exe = self_exe().map_err(|e| (126, e))?;
                let mut c = std::process::Command::new(exe);
                c.arg(&a);
                // text-only applets get their arguments untouched (`dirname /a/b` must not see A:\b)
                let text_only = matches!(a.as_str(), "basename" | "dirname" | "expr" | "seq" | "tr" | "yes" | "printenv" | "uname" | "whoami" | "sleep");
                for x in &argv[1..] {
                    if text_only {
                        c.arg(x);
                    } else {
                        c.arg(path::convert_arg(x));
                    }
                }
                c
            }
            Resolved::SelfShell => {
                // the script / -c text and its arguments go through untouched: flash-sh reads
                // POSIX and native paths itself
                let exe = self_exe().map_err(|e| (126, e))?;
                let mut c = std::process::Command::new(exe);
                c.args(&argv[1..]);
                c
            }
            Resolved::Path(p) => {
                let mut c = None;
                if path::IS_WIN {
                    if let Some((interp, extra)) = shebang_for(&p, self) {
                        let mut cc = std::process::Command::new(interp);
                        for e in extra {
                            cc.arg(e);
                        }
                        cc.arg(&p);
                        c = Some(cc);
                    }
                }
                let mut c = c.unwrap_or_else(|| std::process::Command::new(&p));
                for x in &argv[1..] {
                    c.arg(path::convert_arg(x));
                }
                c
            }
        };
        cmd.current_dir(&self.cwd);
        cmd.env_clear();
        for (k, v) in self.export_env() {
            cmd.env(k, v);
        }
        for (k, v) in temps {
            cmd.env(k, v);
        }
        if is_applet {
            cmd.env("FLASH_SH_APPLET", "1");
        } else {
            cmd.env_remove("FLASH_SH_APPLET");
        }
        Ok(cmd)
    }

    pub fn run_external(&mut self, argv: &[String], temps: &[(String, String)], io: &Io) -> R<i32> {
        let mut cmd = match self.build_command(argv, temps) {
            Ok(c) => c,
            Err((code, msg)) => {
                self.errmsg(io, &msg);
                return Ok(code);
            }
        };
        let child = spawn_with_io(&mut cmd, io);
        drop(cmd);
        match child {
            Ok(mut c) => {
                let st = c.wait().map(proc::status_code).unwrap_or(1);
                proc::unregister(c.id());
                Ok(st)
            }
            Err(e) => {
                self.errmsg(io, &format!("{}: {}", argv[0], e));
                Ok(if e.kind() == std::io::ErrorKind::NotFound { 127 } else { 126 })
            }
        }
    }

    // ---------------------------------------------------------- redirections

    /// Like apply_redirs, but without redirections hands back the caller's Io itself: cloning
    /// it costs an atomic increment + decrement per open fd, on every command.
    pub fn apply_redirs_cow<'a>(&mut self, redirs: &[Redir], io: &'a Io) -> Result<std::borrow::Cow<'a, Io>, String> {
        if redirs.is_empty() {
            return Ok(std::borrow::Cow::Borrowed(io));
        }
        self.apply_redirs(redirs, io).map(std::borrow::Cow::Owned)
    }

    pub fn apply_redirs(&mut self, redirs: &[Redir], io: &Io) -> Result<Io, String> {
        if redirs.is_empty() {
            return Ok(io.clone());
        }
        let mut out = io.clone();
        for r in redirs {
            let default_fd = match r.op {
                RedirOp::In | RedirOp::InOut | RedirOp::DupIn | RedirOp::HereDoc | RedirOp::HereString => 0,
                _ => 1,
            };
            let fd = r.fd.unwrap_or(default_fd) as usize;
            if fd > 9 {
                return Err(format!("{}: bad file descriptor", fd));
            }
            match r.op {
                RedirOp::HereDoc | RedirOp::HereString => {
                    let text = if r.op == RedirOp::HereDoc {
                        let w = r.heredoc.as_ref().and_then(|s| s.get().cloned()).unwrap_or(Word { parts: vec![] });
                        self.expand_nosplit(&w, &out).map_err(|_| "here-document expansion failed".to_string())?
                    } else {
                        let mut s = self.expand_nosplit(&r.target, &out).map_err(|_| "expansion failed".to_string())?;
                        s.push('\n');
                        s
                    };
                    let bytes = decode_raw_bytes(&text).into_owned();
                    let (rd, wr) = make_pipe().map_err(|e| e.to_string())?;
                    std::thread::spawn(move || {
                        let mut wr = wr;
                        let _ = wr.write_all(&bytes);
                    });
                    let rd = Arc::new(rd);
                    builtins::register_owned(&rd);
                    out.fds[fd] = Some(rd);
                    continue;
                }
                _ => {}
            }
            let target = self.expand_nosplit(&r.target, &out).map_err(|_| "redirection expansion failed".to_string())?;
            match r.op {
                RedirOp::DupOut | RedirOp::DupIn => {
                    if target == "-" {
                        out.fds[fd] = None;
                    } else if let Ok(n) = target.trim_end_matches('-').parse::<usize>() {
                        if n > 9 || out.fds[n].is_none() {
                            return Err(format!("{}: Bad file descriptor", target));
                        }
                        out.fds[fd] = out.fds[n].clone();
                        if target.ends_with('-') {
                            out.fds[n] = None;
                        }
                    } else if r.op == RedirOp::DupOut && r.fd.is_none() {
                        // >&file  == &>file
                        let f = self.open_out(&target, false, &out)?;
                        out.fds[1] = Some(f.clone());
                        out.fds[2] = Some(f);
                    } else {
                        return Err(format!("{}: ambiguous redirect", target));
                    }
                }
                RedirOp::In if dev_special_enabled() && dev_kind(&target).is_some() => {
                    let f = dev_pipe(dev_kind(&target).unwrap()).ok_or_else(|| format!("{}: cannot open", target))?;
                    out.fds[fd] = Some(f);
                }
                RedirOp::In if dev_std_fd(&target).is_some() => {
                    // `< /dev/stdin`, `< /dev/fd/3`: the shell's current descriptor (bash on
                    // Linux opens /proc/self/fd/N, Git Bash emulates it)
                    let n = dev_std_fd(&target).unwrap();
                    match out.fds[n].clone() {
                        Some(f) => out.fds[fd] = Some(f),
                        None => return Err(format!("{}: Bad file descriptor", target)),
                    }
                }
                RedirOp::In => {
                    let p = path::resolve(&self.cwd, &target);
                    let f = File::open(&p).map_err(|e| format!("{}: {}", target, io_err_text(&e)))?;
                    let f = Arc::new(f);
                    builtins::register_owned(&f);
                    out.fds[fd] = Some(f);
                }
                RedirOp::InOut => {
                    builtins::note_write_open();
                    let p = path::resolve(&self.cwd, &target);
                    let f = std::fs::OpenOptions::new()
                        .read(true)
                        .write(true)
                        .create(true)
                        .truncate(false)
                        .open(&p)
                        .map_err(|e| format!("{}: {}", target, io_err_text(&e)))?;
                    out.fds[fd] = Some(Arc::new(f));
                }
                RedirOp::Out | RedirOp::Clobber | RedirOp::Append => {
                    if self.opts.noclobber && r.op == RedirOp::Out {
                        let p = path::resolve(&self.cwd, &target);
                        if p.is_file() {
                            return Err(format!("{}: cannot overwrite existing file", target));
                        }
                    }
                    let f = self.open_out(&target, r.op == RedirOp::Append, &out)?;
                    out.fds[fd] = Some(f);
                }
                RedirOp::AndOut | RedirOp::AndAppend => {
                    let f = self.open_out(&target, r.op == RedirOp::AndAppend, &out)?;
                    out.fds[1] = Some(f.clone());
                    out.fds[2] = Some(f);
                }
                _ => {}
            }
        }
        Ok(out)
    }

    /// Open an output redirection target. `/dev/stdout`, `/dev/stderr` and `/dev/fd/N` are the
    /// shell's *current* descriptors (`cur`), as with bash: `{ echo x >/dev/stdout; } >f` writes
    /// to f, and `x=$(echo y >/dev/stdout)` captures y. (Before 1.0.3 they were the descriptors
    /// flash-sh was started with, so such output escaped redirections and `$(…)`.)
    fn open_out(&self, target: &str, append: bool, cur: &Io) -> Result<Fd, String> {
        builtins::note_write_open();
        if let Some(n) = dev_std_fd(target) {
            return cur.fds[n].clone().ok_or_else(|| format!("{}: Bad file descriptor", target));
        }
        let p = path::resolve(&self.cwd, target);
        let mut oo = std::fs::OpenOptions::new();
        oo.write(true).create(true);
        if append {
            oo.append(true);
        } else {
            oo.truncate(true);
        }
        oo.open(&p).map(Arc::new).map_err(|e| format!("{}: {}", target, io_err_text(&e)))
    }

    // ------------------------------------------------------------ assignments

    /// Returns Ok(Err(msg)) for a non-fatal assignment error.
    pub fn do_assign(&mut self, a: &Assign, io: &Io, local: bool) -> R<Result<(), String>> {
        if local {
            self.declare_local(&a.name);
        }
        let is_assoc = matches!(self.lookup(&a.name).map(|v| &v.val), Some(Value::Assoc(_)));
        match &a.value {
            AssignValue::Scalar(w) => {
                let v = self.expand_nosplit(w, io)?;
                if let Some(idx) = &a.index {
                    let (key, i) = if is_assoc {
                        (self.expand_nosplit(idx, io)?, 0)
                    } else {
                        let i = self.arith_word(idx, io)?;
                        (i.to_string(), i)
                    };
                    let v = if a.append {
                        let cur = self.get_elem(&a.name, &key, i).unwrap_or_default();
                        cur + &v
                    } else {
                        v
                    };
                    return Ok(self.set_elem(&a.name, &key, i, v));
                }
                let v = if a.append {
                    if self.lookup(&a.name).map_or(false, |x| x.integer) {
                        // bash evaluates the right side on its own (so its errors name it), then adds
                        let cur = self.get_str(&a.name).unwrap_or_default();
                        let cur = crate::arith::plain_int(&cur).unwrap_or(0);
                        match crate::arith::eval(&v, self) {
                            Ok(n) => cur.wrapping_add(n).to_string(),
                            Err(e) => return Ok(Err(e)),
                        }
                    } else if let Some(Value::Arr(m)) = self.lookup(&a.name).map(|x| x.val.clone()) {
                        let cur = m.get(&0).cloned().unwrap_or_default();
                        cur + &v
                    } else {
                        self.get_str(&a.name).unwrap_or_default() + &v
                    }
                } else {
                    v
                };
                Ok(self.set_var_maybe_int(&a.name, v))
            }
            AssignValue::Array(ws) => {
                if is_assoc {
                    // ([k]=v ...) form
                    let mut items = vec![];
                    for w in ws {
                        let s = self.expand_nosplit(w, io)?;
                        items.push(s);
                    }
                    if !a.append {
                        if let Some(v) = self.lookup_mut(&a.name) {
                            v.val = Value::Assoc(AMap::default());
                        }
                    }
                    for it in items {
                        if let Some(rest) = it.strip_prefix('[') {
                            if let Some(close) = rest.find("]=") {
                                let k = rest[..close].to_string();
                                let v = rest[close + 2..].to_string();
                                let _ = self.set_elem(&a.name, &k, 0, v);
                            }
                        }
                    }
                    return Ok(Ok(()));
                }
                let mut vals: Vec<(Option<i64>, String)> = vec![];
                for w in ws {
                    // [n]=value element syntax
                    if let Some(WordPart::Lit(first)) = w.parts.first() {
                        if first.starts_with('[') {
                            if let Some(close) = first.find("]=") {
                                let idx_src = first[1..close].to_string();
                                let mut rest_parts = w.parts.clone();
                                rest_parts[0] = WordPart::Lit(first[close + 2..].to_string());
                                let v = self.expand_nosplit(&Word { parts: rest_parts }, io)?;
                                let i = match crate::arith::eval(&idx_src, self) {
                                    Ok(i) => i,
                                    Err(e) => return Ok(Err(e)),
                                };
                                vals.push((Some(i), v));
                                continue;
                            }
                        }
                    }
                    for s in self.expand_word(w, io)? {
                        vals.push((None, s));
                    }
                }
                let mut m: BTreeMap<usize, String> = if a.append {
                    match self.lookup(&a.name).map(|v| v.val.clone()) {
                        Some(Value::Arr(m)) => m,
                        Some(Value::Str(s)) => [(0usize, s)].into_iter().collect(),
                        _ => BTreeMap::new(),
                    }
                } else {
                    BTreeMap::new()
                };
                let mut next = m.keys().last().map_or(0, |k| k + 1);
                for (i, v) in vals {
                    let idx = match i {
                        // `[-1]=v` counts from the end; before the first element bash reports
                        // "[-9]=v: bad array subscript" and skips it (no write to element 0)
                        Some(x) if x < 0 => {
                            let r = m.keys().last().map_or(0, |k| *k as i64 + 1) + x;
                            if r < 0 {
                                self.errmsg(io, &format!("[{}]={}: bad array subscript", x, v));
                                continue;
                            }
                            r as usize
                        }
                        Some(x) => x as usize,
                        None => next,
                    };
                    m.insert(idx, v);
                    next = idx + 1;
                }
                if local {
                    if let Some(f) = self.locals.last_mut() {
                        let e = f.get_mut(&a.name).unwrap();
                        e.val = Value::Arr(m);
                        e.unset = false;
                        return Ok(Ok(()));
                    }
                }
                if let Some(v) = self.lookup_mut(&a.name) {
                    if v.readonly {
                        return Ok(Err(format!("{}: readonly variable", a.name)));
                    }
                    v.val = Value::Arr(m);
                    v.unset = false;
                } else {
                    self.globals.insert(a.name.clone(), Var { val: Value::Arr(m), ..Var::new(String::new()) });
                }
                Ok(Ok(()))
            }
        }
    }

    pub fn get_elem(&self, name: &str, key: &str, idx: i64) -> Option<String> {
        match &self.lookup(name)?.val {
            Value::Str(s) => {
                if idx == 0 {
                    Some(s.clone())
                } else {
                    None
                }
            }
            Value::Arr(m) => {
                let i = if idx < 0 {
                    let len = m.keys().last().map_or(0, |k| *k as i64 + 1);
                    len + idx
                } else {
                    idx
                };
                if i < 0 {
                    return None;
                }
                m.get(&(i as usize)).cloned()
            }
            Value::Assoc(m) => m.get(key).cloned(),
        }
    }

    /// Run the EXIT trap (once). Returns the exit status if the trap itself ran `exit N`.
    pub fn run_exit_trap(&mut self, io: &Io) -> Option<i32> {
        if let Some(t) = self.traps.remove("EXIT") {
            if t.is_empty() {
                return None;
            }
            let st = self.status;
            let r = self.run_source(&t, io);
            self.status = st;
            if let Err(Flow::Exit(n)) = r {
                return Some(n);
            }
        }
        None
    }

    /// Exit status for a fatal expansion error here (see `paren_sub`).
    pub fn fatal_status(&self) -> i32 {
        if self.paren_sub {
            1
        } else {
            fatal_expansion_status()
        }
    }

    /// A copy of the shell for a subshell: own $BASHPID, traps reset (ignored signals stay ignored).
    pub fn subshell_clone(&self) -> Shell {
        let mut sub = self.clone();
        sub.subshell += 1;
        sub.bashpid = crate::jobs::synthetic_id();
        sub.traps.retain(|_, v| v.is_empty());
        sub
    }

    /// Run a trap's command text with $? preserved; `exit` inside it propagates.
    pub fn run_trap(&mut self, name: &str, io: &Io) -> R<()> {
        let cmd = match self.traps.get(name) {
            Some(c) if !c.is_empty() => c.clone(),
            _ => return Ok(()),
        };
        if self.in_trap {
            return Ok(());
        }
        self.in_trap = true;
        let st = self.status;
        let line = self.line;
        self.trap_line = Some(line);
        let r = self.run_source(&cmd, io);
        self.trap_line = None;
        self.in_trap = false;
        self.status = st;
        self.line = line;
        match r {
            Err(Flow::Exit(n)) => Err(Flow::Exit(n)),
            _ => Ok(()),
        }
    }

    /// After a builtin: deliver a signal the script sent to itself (`kill -TERM $$`).
    fn after_builtin(&mut self, io: &Io) -> R<()> {
        let pend: Vec<String> = SIG_TRAP_PENDING.with(|p| std::mem::take(&mut *p.borrow_mut()));
        for cmd in pend {
            let st = self.status;
            let r = self.run_source(&cmd, io);
            self.status = st;
            if let Err(Flow::Exit(n)) = r {
                return Err(Flow::Exit(n));
            }
        }
        let sig = SELF_SIGNAL.with(|s| s.replace(0));
        if sig != 0 {
            flush_out();
            return Err(Flow::Exit(128 + sig));
        }
        Ok(())
    }
}

thread_local! {
    /// emptied function-local variable tables, reused by call_function
    static FRAME_POOL: std::cell::RefCell<Vec<HashMap<String, Var>>> = const { std::cell::RefCell::new(Vec::new()) };
}

static TEMPS: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

/// A pending `>(cmd)`: cmd runs with the file as its stdin once the command that wrote the file
/// is done. `seq` orders the entries, `thread` is the thread (pipeline stage, command
/// substitution reader side…) that expanded it, and `persistent` marks one opened by a bare
/// `exec >(…)`, whose file stays the shell's output until the shell (or subshell) ends.
struct OutSub {
    seq: u64,
    thread: std::thread::ThreadId,
    persistent: bool,
    path: PathBuf,
    prog: Arc<Program>,
    sh: Shell,
    io: Io,
}
static OUTSUBS: Mutex<Vec<OutSub>> = Mutex::new(Vec::new());
static OUTSUB_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// entries in OUTSUBS: lets every command skip the lock when there are none (the usual case)
static OUTSUB_PENDING: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

pub fn register_temp(p: PathBuf) {
    TEMPS.lock().unwrap().push(p);
}

pub fn register_outsub(p: PathBuf, prog: Arc<Program>, sh: Shell, io: Io) {
    let seq = OUTSUB_SEQ.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let thread = std::thread::current().id();
    let mut v = OUTSUBS.lock().unwrap();
    v.push(OutSub { seq, thread, persistent: false, path: p, prog, sh, io });
    OUTSUB_PENDING.store(v.len(), std::sync::atomic::Ordering::SeqCst);
}

/// The sequence number the next `>(cmd)` will get: a command notes it before it runs, and
/// afterwards hands it to `run_outsubs_since` / `persist_outsubs_since`.
pub fn outsub_mark() -> u64 {
    OUTSUB_SEQ.load(std::sync::atomic::Ordering::SeqCst)
}

fn run_outsub(o: OutSub) {
    let OutSub { path, prog, mut sh, io, .. } = o;
    if let Ok(f) = File::open(&path) {
        let mut io2 = io.clone();
        io2.fds[0] = Some(Arc::new(f));
        let _ = sh.run_program(&prog, &io2);
        flush_out();
    }
    // `io` (and with it any pipe write end the consumer writes to) is dropped here, so a reader
    // downstream (`| wc`, `$(…)`) sees end of file
}

/// Run the `>(cmd)` consumers this thread registered since `mark` (the writer is done with
/// their files). `with_persistent` also runs those kept by a bare `exec`: used when a subshell,
/// a pipeline stage or a command substitution ends, as its `exec` redirections end with it.
/// Before 1.0.3 they all ran only when flash-sh exited, while still holding the Io they were
/// expanded in: `x=$(echo hi > >(cat))` and `echo x | tee >(cat) | cat` waited for ever.
pub fn run_outsubs_since(mark: u64, with_persistent: bool) {
    if OUTSUB_PENDING.load(std::sync::atomic::Ordering::SeqCst) == 0 {
        return;
    }
    let me = std::thread::current().id();
    let mine: Vec<OutSub> = {
        let mut v = OUTSUBS.lock().unwrap();
        let mut keep = Vec::with_capacity(v.len());
        let mut mine = vec![];
        for o in v.drain(..) {
            if o.thread == me && o.seq >= mark && (with_persistent || !o.persistent) {
                mine.push(o);
            } else {
                keep.push(o);
            }
        }
        *v = keep;
        OUTSUB_PENDING.store(v.len(), std::sync::atomic::Ordering::SeqCst);
        mine
    };
    for o in mine {
        run_outsub(o);
    }
}

/// `exec >(cmd)` (no command): the file stays open as the shell's output, so its consumer waits
/// until the shell or subshell ends.
pub fn persist_outsubs_since(mark: u64) {
    if OUTSUB_PENDING.load(std::sync::atomic::Ordering::SeqCst) == 0 {
        return;
    }
    let me = std::thread::current().id();
    for o in OUTSUBS.lock().unwrap().iter_mut() {
        if o.thread == me && o.seq >= mark {
            o.persistent = true;
        }
    }
}

/// Run pending `>(cmd)` consumers (with their file as stdin) and delete temp files.
pub fn flush_procsubs() {
    loop {
        let subs: Vec<OutSub> = std::mem::take(&mut *OUTSUBS.lock().unwrap());
        OUTSUB_PENDING.store(0, std::sync::atomic::Ordering::SeqCst);
        if subs.is_empty() {
            break;
        }
        for o in subs {
            run_outsub(o);
        }
    }
    for p in std::mem::take(&mut *TEMPS.lock().unwrap()) {
        let _ = std::fs::remove_file(p);
    }
}

thread_local! {
    /// trap commands for signals the script sent to itself, run after the current builtin
    pub static SIG_TRAP_PENDING: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
    /// a signal the script sent to itself with no trap: the shell (or subshell) ends with 128+sig
    pub static SELF_SIGNAL: std::cell::Cell<i32> = const { std::cell::Cell::new(0) };
}

thread_local! {
    /// `exec >file` with no command: the new Io to use for the rest of the current program.
    pub static EXEC_IO: std::cell::RefCell<Option<Io>> = const { std::cell::RefCell::new(None) };
}

pub fn spawn_with_io(cmd: &mut std::process::Command, io: &Io) -> std::io::Result<std::process::Child> {
    use std::process::Stdio;
    // the child (and whatever it leaves running) can read these: settle `read`'s window first
    // and never defer its hand-back on them again
    builtins::hand_off(io);
    let mk = |f: &Option<Fd>| -> std::io::Result<Stdio> {
        match f {
            Some(f) => Ok(Stdio::from(f.try_clone()?)),
            None => Ok(Stdio::null()),
        }
    };
    cmd.stdin(mk(&io.fds[0])?);
    cmd.stdout(mk(&io.fds[1])?);
    cmd.stderr(mk(&io.fds[2])?);
    flush_out();
    proc::configure(cmd);
    let c = cmd.spawn()?;
    proc::register(&c);
    crate::jobs::note_child(c.id());
    // release our copies of the stdio handles held inside `cmd`
    cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    Ok(c)
}

struct CmdCache {
    path: String,
    cwd: PathBuf,
    map: std::collections::HashMap<String, PathBuf>,
}

static CMD_CACHE: Mutex<Option<CmdCache>> = Mutex::new(None);

fn path_has_relative(pathv: &str) -> bool {
    split_path_list(pathv).iter().any(|d| d.is_empty() || !(d.starts_with('/') || std::path::Path::new(d).is_absolute()))
}

fn cmd_cache_get(pathv: &str, cwd: &std::path::Path, name: &str) -> Option<PathBuf> {
    let g = CMD_CACHE.lock().ok()?;
    let c = g.as_ref()?;
    if c.path != pathv || (c.cwd != cwd && path_has_relative(pathv)) {
        return None;
    }
    let p = c.map.get(name)?;
    if p.is_file() {
        Some(p.clone())
    } else {
        None
    }
}

fn cmd_cache_put(pathv: &str, cwd: &std::path::Path, name: &str, p: &std::path::Path) {
    if let Ok(mut g) = CMD_CACHE.lock() {
        let fresh = match g.as_ref() {
            Some(c) => c.path != pathv || c.cwd != cwd,
            None => true,
        };
        if fresh {
            *g = Some(CmdCache { path: pathv.to_string(), cwd: cwd.to_path_buf(), map: Default::default() });
        }
        if let Some(c) = g.as_mut() {
            c.map.insert(name.to_string(), p.to_path_buf());
        }
    }
}

/// `hash -r`: forget remembered command locations.
pub fn cmd_cache_clear() {
    if let Ok(mut g) = CMD_CACHE.lock() {
        *g = None;
    }
}

/// Path of our own executable (cached: applets re-run it).
fn self_exe() -> Result<PathBuf, String> {
    static EXE: std::sync::OnceLock<Result<PathBuf, String>> = std::sync::OnceLock::new();
    EXE.get_or_init(|| std::env::current_exe().map_err(|e| e.to_string())).clone()
}

pub fn io_err_text(e: &std::io::Error) -> String {
    match e.kind() {
        std::io::ErrorKind::NotFound => "No such file or directory".into(),
        std::io::ErrorKind::PermissionDenied => "Permission denied".into(),
        std::io::ErrorKind::IsADirectory => "Is a directory".into(),
        _ => {
            let s = e.to_string();
            match s.find(" (os error") {
                Some(i) => s[..i].to_string(),
                None => s,
            }
        }
    }
}

pub fn split_path_list(v: &str) -> Vec<String> {
    if path::IS_WIN {
        let mut out = vec![];
        for piece in v.split(';') {
            if !piece.contains(':') {
                out.push(piece.to_string());
                continue;
            }
            // Split on ':' except when it is a Windows drive prefix like `C:\...` or `C:/...`
            let bytes = piece.as_bytes();
            let mut start = 0usize;
            let mut i = 0usize;
            while i < bytes.len() {
                if bytes[i] == b':' {
                    let is_drive = i == start + 1
                        && bytes[start].is_ascii_alphabetic()
                        && (i + 1 == bytes.len() || bytes[i + 1] == b'\\' || bytes[i + 1] == b'/');
                    if !is_drive {
                        out.push(piece[start..i].to_string());
                        start = i + 1;
                    }
                }
                i += 1;
            }
            out.push(piece[start..].to_string());
        }
        out
    } else {
        v.split(':').map(|s| s.to_string()).collect()
    }
}

fn pathext(sh: &Shell) -> Vec<String> {
    sh.get_str("PATHEXT")
        .unwrap_or_else(|| ".COM;.EXE;.BAT;.CMD".into())
        .split(';')
        .filter(|s| !s.is_empty())
        .map(|s| s.to_ascii_lowercase())
        .collect()
}

fn find_exe_variant(p: &std::path::Path, sh: &Shell) -> Option<PathBuf> {
    if !path::IS_WIN {
        if p.is_file() {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                if let Ok(m) = p.metadata() {
                    if m.permissions().mode() & 0o111 == 0 {
                        return None;
                    }
                }
            }
            return Some(p.to_path_buf());
        }
        return None;
    }
    let exts = pathext(sh);
    let has_ext = p
        .extension()
        .map(|e| exts.contains(&format!(".{}", e.to_string_lossy().to_ascii_lowercase())))
        .unwrap_or(false);
    if has_ext && p.is_file() {
        return Some(p.to_path_buf());
    }
    for e in &exts {
        let mut s = p.as_os_str().to_owned();
        s.push(e);
        let c = PathBuf::from(s);
        if c.is_file() {
            return Some(c);
        }
    }
    // extension-less script with a shebang
    if p.is_file() && shebang_for(p, sh).is_some() {
        return Some(p.to_path_buf());
    }
    None
}

/// Windows only: how to run a `#!` script. Returns (program, extra args).
fn shebang_for(p: &std::path::Path, sh: &Shell) -> Option<(PathBuf, Vec<String>)> {
    thread_local! {
        static SHEBANG_DEPTH: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    }
    struct Guard;
    impl Drop for Guard {
        fn drop(&mut self) {
            SHEBANG_DEPTH.with(|d| d.set(d.get().saturating_sub(1)));
        }
    }
    let depth = SHEBANG_DEPTH.with(|d| {
        let cur = d.get();
        d.set(cur + 1);
        cur
    });
    let _guard = Guard;
    if depth >= 8 {
        return None;
    }
    let mut f = File::open(p).ok()?;
    let mut buf = [0u8; 256];
    let n = f.read(&mut buf).ok()?;
    if n < 2 || &buf[..2] != b"#!" {
        return None;
    }
    let line = String::from_utf8_lossy(&buf[2..n]);
    let line = line.lines().next()?.trim().to_string();
    let mut parts = line.split_whitespace().map(|s| s.to_string());
    let mut prog = parts.next()?;
    let mut rest: Vec<String> = parts.collect();
    let base = |s: &str| s.rsplit(['/', '\\']).next().unwrap_or(s).to_string();
    if base(&prog) == "env" && !rest.is_empty() {
        prog = rest.remove(0);
        while rest.first().map_or(false, |a| a.starts_with('-')) {
            rest.remove(0);
        }
    }
    let b = base(&prog);
    if matches!(b.as_str(), "sh" | "bash" | "dash" | "zsh" | "flash-sh") {
        return Some((std::env::current_exe().ok()?, rest));
    }
    let candidates = if b.starts_with("python") { vec![b.clone(), "python".to_string(), "py".to_string()] } else { vec![b.clone()] };
    for c in candidates {
        if let Resolved::Path(pp) = sh.resolve_command(&c) {
            return Some((pp, rest));
        }
    }
    None
}

pub fn quote_for_trace(s: &str) -> String {
    if !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || "_-./=:,+@%^".contains(c)) {
        s.to_string()
    } else {
        format!("'{}'", s.replace('\'', "'\\''"))
    }
}

impl crate::arith::ArithEnv for Shell {
    fn get_int_fast(&self, name: &str) -> Option<i64> {
        if matches!(name, "RANDOM" | "EPOCHSECONDS" | "EPOCHREALTIME" | "_" | "SECONDS" | "LINENO" | "BASHPID" | "FUNCNAME") {
            return None;
        }
        match self.lookup(name) {
            Some(Var { val: Value::Str(s), unset: false, .. }) => crate::arith::plain_int(s),
            _ => None,
        }
    }
    fn get_var(&mut self, name: &str, idx: Option<i64>) -> Result<Option<String>, String> {
        Ok(match idx {
            None => self.get_str(name),
            Some(i) => self.get_elem(name, &i.to_string(), i),
        })
    }
    fn set_var(&mut self, name: &str, idx: Option<i64>, v: i64) -> Result<(), String> {
        if self.arith_ro > 0 {
            return Err(crate::arith::RO_MSG.to_string());
        }
        match idx {
            None => self.set_var_int(name, v),
            Some(i) => self.set_elem(name, &i.to_string(), i, v.to_string()),
        }
    }
    fn nounset(&self) -> bool {
        self.opts.nounset
    }
    fn is_assoc(&self, name: &str) -> bool {
        matches!(self.lookup(name).map(|v| &v.val), Some(Value::Assoc(_)))
    }
    fn get_key(&mut self, name: &str, key: &str) -> Result<Option<String>, String> {
        Ok(self.get_elem(name, key, 0))
    }
    fn set_key(&mut self, name: &str, key: &str, v: i64) -> Result<(), String> {
        if self.arith_ro > 0 {
            return Err(crate::arith::RO_MSG.to_string());
        }
        self.set_elem(name, key, 0, v.to_string())
    }
    fn read_only(&self) -> bool {
        self.arith_ro > 0
    }
}

/// (user, system) CPU seconds of this process and its waited-for children (Unix); this process
/// only on Windows (child processes run in their own accounting).
fn cpu_times() -> (f64, f64) {
    #[cfg(unix)]
    {
        let mut u = 0.0;
        let mut k = 0.0;
        for who in [libc::RUSAGE_SELF, libc::RUSAGE_CHILDREN] {
            let mut ru: libc::rusage = unsafe { std::mem::zeroed() };
            if unsafe { libc::getrusage(who, &mut ru) } == 0 {
                u += ru.ru_utime.tv_sec as f64 + ru.ru_utime.tv_usec as f64 / 1e6;
                k += ru.ru_stime.tv_sec as f64 + ru.ru_stime.tv_usec as f64 / 1e6;
            }
        }
        (u, k)
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::FILETIME;
        use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};
        let z = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
        let (mut a, mut b, mut k, mut u) = (z, z, z, z);
        let ok = unsafe { GetProcessTimes(GetCurrentProcess(), &mut a, &mut b, &mut k, &mut u) };
        if ok == 0 {
            return (0.0, 0.0);
        }
        let f = |t: FILETIME| ((t.dwHighDateTime as u64) << 32 | t.dwLowDateTime as u64) as f64 / 1e7;
        (f(u), f(k))
    }
    #[cfg(not(any(unix, windows)))]
    {
        (0.0, 0.0)
    }
}

/// bash's TIMEFORMAT: %[p][l]R / U / S, %P, %%. Digits p = 0..3 (default 3); l = MMmSS.FFs.
pub fn format_times(fmt: &str, real: f64, user: f64, sys: f64) -> String {
    let cs: Vec<char> = fmt.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < cs.len() {
        if cs[i] != '%' {
            out.push(cs[i]);
            i += 1;
            continue;
        }
        i += 1;
        if i >= cs.len() {
            out.push('%');
            break;
        }
        if cs[i] == '%' {
            out.push('%');
            i += 1;
            continue;
        }
        if cs[i] == 'P' {
            let p = if real > 0.0 { (user + sys) / real * 100.0 } else { 0.0 };
            out.push_str(&format!("{:.2}", p));
            i += 1;
            continue;
        }
        let mut prec = 3usize;
        if cs[i].is_ascii_digit() {
            prec = (cs[i] as usize - '0' as usize).min(3);
            i += 1;
        }
        let mut long = false;
        if i < cs.len() && cs[i] == 'l' {
            long = true;
            i += 1;
        }
        let v = match cs.get(i) {
            Some('R') => real,
            Some('U') => user,
            Some('S') => sys,
            _ => {
                out.push('%');
                continue;
            }
        };
        i += 1;
        // truncate (bash does not round)
        let scale = 10f64.powi(prec as i32);
        let v = (v * scale).floor() / scale;
        if long {
            let m = (v / 60.0).floor();
            let sec = v - m * 60.0;
            out.push_str(&format!("{}m{:.*}s", m as u64, prec, sec));
        } else {
            out.push_str(&format!("{:.*}", prec, v));
        }
    }
    out
}

/// `/dev/zero`, `/dev/urandom`, `/dev/random` for reading on systems without them (Windows;
/// FLASH_SH_FAKE_DEV=1 turns this on elsewhere, for tests).
pub fn dev_special_enabled() -> bool {
    path::IS_WIN || std::env::var_os("FLASH_SH_FAKE_DEV").is_some()
}

/// Some(true) = random bytes, Some(false) = zeros.
pub fn dev_kind(s: &str) -> Option<bool> {
    match s {
        "/dev/zero" => Some(false),
        "/dev/urandom" | "/dev/random" => Some(true),
        _ => None,
    }
}

/// A pipe whose other end a thread keeps filling (zeros or OS random bytes) until the reader closes it.
pub fn dev_pipe(random: bool) -> Option<Fd> {
    let (r, mut w) = make_pipe().ok()?;
    std::thread::spawn(move || {
        let mut buf = vec![0u8; 64 * 1024];
        loop {
            if random && !fill_random(&mut buf) {
                return;
            }
            if w.write_all(&buf).is_err() {
                return;
            }
        }
    });
    Some(Arc::new(r))
}

/// Fill buf from the operating system's CSPRNG.
pub(crate) fn fill_random(buf: &mut [u8]) -> bool {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Security::Cryptography::{BCryptGenRandom, BCRYPT_USE_SYSTEM_PREFERRED_RNG};
        unsafe { BCryptGenRandom(std::ptr::null_mut(), buf.as_mut_ptr(), buf.len() as u32, BCRYPT_USE_SYSTEM_PREFERRED_RNG) == 0 }
    }
    #[cfg(not(windows))]
    {
        use std::io::Read;
        std::fs::File::open("/dev/urandom").and_then(|mut f| f.read_exact(buf)).is_ok()
    }
}

/// Generate `len` cryptographically random ASCII alphanumeric characters (falling back to
/// timestamp/PID mixing only if the OS CSPRNG is unavailable).
pub(crate) fn random_alnum(len: usize) -> String {
    const ALPH: &[u8] = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";
    let mut raw = vec![0u8; len.max(1)];
    let ok = fill_random(&mut raw);
    let mut out = String::with_capacity(len);
    if ok {
        for &b in &raw[..len] {
            out.push(ALPH[(b as usize) % ALPH.len()] as char);
        }
        return out;
    }
    let mut state: u64 = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos() as u64
        ^ ((std::process::id() as u64) << 32)
        ^ (&len as *const usize as u64);
    for _ in 0..len {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        out.push(ALPH[(state as usize) % ALPH.len()] as char);
    }
    out
}

/// Atomically create a new private file (`O_CREAT | O_EXCL`, mode `0600` on Unix).
pub(crate) fn open_private_temp_file(path: &std::path::Path) -> std::io::Result<File> {
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    opts.open(path)
}

/// Atomically create a new private directory (mode `0700` on Unix).
pub(crate) fn create_private_temp_dir(path: &std::path::Path) -> std::io::Result<()> {
    #[allow(unused_mut)]
    let mut db = std::fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        db.mode(0o700);
    }
    db.create(path)
}
