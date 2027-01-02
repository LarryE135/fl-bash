//! A self-written subset of GNU `find`. Paths are always printed with `/` separators.
use crate::pattern;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

#[derive(Debug, Clone)]
enum Cmp {
    Lt(f64),
    Gt(f64),
    Eq(f64),
}

impl Cmp {
    fn parse(s: &str) -> Option<Cmp> {
        let (num, cmp): (&str, fn(f64) -> Cmp) = match s.as_bytes().first() {
            Some(b'+') => (&s[1..], Cmp::Gt),
            Some(b'-') => (&s[1..], Cmp::Lt),
            _ => (s, Cmp::Eq),
        };
        num.parse::<f64>().ok().filter(|v| v.is_finite() && *v >= 0.0).map(cmp)
    }
    fn test(&self, v: f64) -> bool {
        match self {
            Cmp::Lt(n) => v < *n,
            Cmp::Gt(n) => v > *n,
            Cmp::Eq(n) => v == *n,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PermMatch {
    Exact, // mode == target
    All,   // (mode & target) == target   (-MODE)
    Any,   // target == 0 || (mode & target) != 0  (/MODE)
}

#[allow(dead_code)]
enum E {
    Comma(Vec<E>),
    And(Vec<E>),
    Or(Vec<E>),
    Not(Box<E>),
    True,
    False,
    Name(pattern::Pattern, bool),
    Path(pattern::Pattern, bool),
    LinkName(pattern::Pattern),
    Regex(regex::bytes::Regex),
    Backref(Box<super::sed::BackrefRegex>),
    Type(Vec<char>),
    XType(Vec<char>),
    Links(Cmp),
    Owner { user: bool, id: Option<Cmp> }, // None tests for a missing account
    SameFile(u64, u64),
    Inum(std::cmp::Ordering, u64),
    Size(Cmp, u64),
    Time(Cmp, u64 /*unit secs*/, char /* m a c */, bool /* daystart */),
    Newer(char /* m a c B */, (i64, u32) /* (secs, nanos) */),
    Perm(PermMatch, u32 /* file target */, u32 /* dir target */),
    Readable,
    Writable,
    Executable,
    Empty,
    Print(Option<usize>, bool /*0*/),
    Printf(Option<usize>, String, bool /* numeric size padding */),
    Ls(Option<usize>),
    Delete,
    Exec { id: usize, cmd: Vec<String>, plus: bool, confirm: bool, in_dir: bool },
    Prune,
    Quit,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FollowMode {
    Never,      // -P (default)
    CommandLine, // -H
    Always,     // -L / -follow
}

#[cfg(unix)]
type FsDev = u64;
#[cfg(not(unix))]
type FsDev = Option<std::ffi::OsString>;

fn fs_dev_of(native: &Path, meta: &std::fs::Metadata) -> FsDev {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let _ = native;
        meta.dev()
    }
    #[cfg(not(unix))]
    {
        let _ = meta;
        let canon = std::fs::canonicalize(native).unwrap_or_else(|_| PathBuf::from(native));
        canon.components().next().map(|c| c.as_os_str().to_os_string())
    }
}

fn filesystem_type(native: &Path) -> String {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Storage::FileSystem::{GetVolumeInformationW, GetVolumePathNameW};
        let path: Vec<u16> = native.as_os_str().encode_wide().chain(Some(0)).collect();
        let mut root = vec![0u16; 32768];
        let mut name = [0u16; 256];
        // Both Win32 calls receive writable buffers sized in UTF-16 code units.
        unsafe {
            if GetVolumePathNameW(path.as_ptr(), root.as_mut_ptr(), root.len() as u32) != 0
                && GetVolumeInformationW(root.as_ptr(), std::ptr::null_mut(), 0, std::ptr::null_mut(),
                    std::ptr::null_mut(), std::ptr::null_mut(), name.as_mut_ptr(), name.len() as u32) != 0
            {
                let len = name.iter().position(|&c| c == 0).unwrap_or(name.len());
                return String::from_utf16_lossy(&name[..len]).to_ascii_lowercase();
            }
        }
    }
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::ffi::OsStrExt;
        if let Ok(path) = std::ffi::CString::new(native.as_os_str().as_bytes()) {
            let mut fs = std::mem::MaybeUninit::<libc::statfs>::uninit();
            // statfs initializes the structure on success.
            if unsafe { libc::statfs(path.as_ptr(), fs.as_mut_ptr()) } == 0 {
                return match unsafe { fs.assume_init() }.f_type as u32 {
                    0xef53 => "ext4", 0x01021994 => "tmpfs", 0x794c7630 => "overlay",
                    0x58465342 => "xfs", 0x9123683e => "btrfs", 0x9fa0 => "proc",
                    0x6969 => "nfs", 0x5346544e => "ntfs", _ => "unknown",
                }.into();
            }
        }
    }
    let _ = native;
    "unknown".into()
}

fn allocated_blocks(native: &Path, m: &std::fs::Metadata) -> u64 {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let _ = native;
        m.blocks()
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::{
            FileStandardInfo, GetFileInformationByHandleEx, FILE_STANDARD_INFO,
        };
        if !m.file_type().is_symlink() && !m.is_dir() {
            if let Ok(f) = std::fs::File::open(native) {
                let mut info: FILE_STANDARD_INFO = unsafe { std::mem::zeroed() };
                let ok = unsafe {
                    GetFileInformationByHandleEx(
                        f.as_raw_handle() as _,
                        FileStandardInfo,
                        (&mut info as *mut FILE_STANDARD_INFO).cast(),
                        std::mem::size_of::<FILE_STANDARD_INFO>() as u32,
                    )
                };
                if ok != 0 {
                    return super::fs_ops::win_allocated_bytes(info.AllocationSize) / 512;
                }
            }
        }
        let sz = m.len();
        sz.div_ceil(512)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = native;
        let sz = m.len();
        sz.div_ceil(512)
    }
}

struct Ctx<'a> {
    outputs: Vec<std::io::BufWriter<std::fs::File>>,
    out: std::io::BufWriter<&'a std::fs::File>,
    io: &'a crate::shell::Io,
    status: i32,
    quit: bool,
    cwd: &'a Path,
    plus_batches: Vec<(usize, Vec<String>, Vec<String>, Option<PathBuf> /* in_dir */)>,
    now: SystemTime,
    follow: FollowMode,
    xdev: bool,
    root_dev: Option<FsDev>,
    ancestors: Vec<PathBuf>,
    tz: Option<String>,
    #[cfg(windows)]
    want_win_meta: bool,
}

struct EntryMeta {
    ft: Option<std::fs::FileType>,
    meta: Option<std::io::Result<std::fs::Metadata>>,
}

impl EntryMeta {
    fn from_meta(m: std::fs::Metadata) -> Self {
        let ft = Some(m.file_type());
        Self { ft, meta: Some(Ok(m)) }
    }
    fn file_type(&mut self, native: &Path, depth: usize, ctx: &Ctx<'_>) -> Option<std::fs::FileType> {
        if let Some(ft) = self.ft {
            if !ctx.follow_at(depth) || !ft.is_symlink() {
                return Some(ft);
            }
        }
        self.meta(native, depth, ctx).ok().map(|m| m.file_type())
    }
    fn meta(&mut self, native: &Path, depth: usize, ctx: &Ctx<'_>) -> Result<&std::fs::Metadata, &std::io::Error> {
        if self.meta.is_none() {
            self.meta = Some(ctx.meta(native, depth));
        }
        self.meta.as_ref().unwrap().as_ref()
    }
    fn is_dir(&mut self, native: &Path, depth: usize, ctx: &Ctx<'_>) -> bool {
        self.file_type(native, depth, ctx).is_some_and(|ft| ft.is_dir())
    }
}

#[cfg(windows)]
fn printf_needs_meta(fmt: &str) -> bool {
    let b = fmt.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'\\' {
            i += 2;
            continue;
        }
        if b[i] == b'%' && i + 1 < b.len() {
            if matches!(b[i + 1], b's' | b'k' | b'b' | b'u' | b'g' | b'U' | b'G' | b'T' | b't' | b'A' | b'a' | b'C' | b'c' | b'm' | b'M') {
                return true;
            }
            i += 2;
            continue;
        }
        i += 1;
    }
    false
}

#[cfg(windows)]
fn expr_needs_meta(e: &E) -> bool {
    match e {
        E::Comma(v) | E::And(v) | E::Or(v) => v.iter().any(expr_needs_meta),
        E::Not(a) => expr_needs_meta(a),
        E::Size(..) | E::Time(..) | E::Newer(..) | E::Perm(..) | E::Readable | E::Writable | E::Executable | E::Empty | E::Ls(_) => true,
        E::Printf(_, fmt, _) => printf_needs_meta(fmt),
        _ => false,
    }
}

fn link_loop(err: &std::io::Error) -> bool {
    #[cfg(unix)]
    { err.raw_os_error() == Some(libc::ELOOP) }
    #[cfg(windows)]
    { err.raw_os_error() == Some(windows_sys::Win32::Foundation::ERROR_CANT_RESOLVE_FILENAME as i32) }
}

fn link_target(path: &Path) -> String {
    let target = crate::shell::encode_os_str(path.as_os_str(), false);
    #[cfg(windows)]
    let target = target.replace('\\', "/");
    target
}

impl Ctx<'_> {
    fn errf(&self, args: std::fmt::Arguments<'_>) {
        self.io.errf(args);
    }
    #[cold]
    fn output_failed(&mut self, e: std::io::Error) {
        self.status = super::output_error(self.io, "find", &e, 1);
        self.quit = true;
        self.plus_batches.clear();
    }
    fn output(&mut self, file: Option<usize>) -> &mut dyn Write {
        match file {
            Some(i) => &mut self.outputs[i],
            None => &mut self.out,
        }
    }
    fn flush_output(&mut self) -> bool {
        for file in &mut self.outputs {
            if let Err(e) = file.flush() {
                self.output_failed(e);
                return false;
            }
        }
        if let Err(e) = self.out.flush() {
            self.output_failed(e);
            return false;
        }
        true
    }
    fn follow_at(&self, depth: usize) -> bool {
        match self.follow {
            FollowMode::Always => true,
            FollowMode::CommandLine => depth == 0,
            FollowMode::Never => false,
        }
    }
    fn meta(&self, native: &Path, depth: usize) -> std::io::Result<std::fs::Metadata> {
        if self.follow_at(depth) {
            std::fs::metadata(native).or_else(|err| {
                if link_loop(&err) { Err(err) } else { std::fs::symlink_metadata(native) }
            })
        } else {
            std::fs::symlink_metadata(native)
        }
    }
    fn confirm(&mut self, prompt: std::fmt::Arguments<'_>) -> bool {
        if !self.flush_output() { return false; }
        crate::shell::flush_out();
        self.io.errf(prompt);
        let mut line = Vec::new();
        let mut b = [0u8; 1];
        if let Some(mut f) = self.io.fds[0].as_deref() {
            loop {
                match f.read(&mut b) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {
                        line.push(b[0]);
                        if b[0] == b'\n' {
                            break;
                        }
                    }
                }
            }
        }
        matches!(line.first(), Some(b'y' | b'Y'))
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RegexType {
    Emacs,
    Bre,
    MinimalBre,
    Awk,
    Ere,
}

fn emacs_to_ere(pat: &str) -> String {
    let bs = pat.as_bytes();
    let mut out = Vec::with_capacity(bs.len() + 8);
    let mut i = 0;
    let mut in_bracket = false;
    let mut bracket_start = 0;
    while i < bs.len() {
        let c = bs[i];
        if in_bracket {
            // The default Emacs dialect treats an inner '[' literally,
            // even when the text resembles a POSIX named class.
            if c == b'[' {
                out.extend_from_slice(b"[.[.]");
                i += 1;
                continue;
            }
            out.push(c);
            if c == b']' && i > bracket_start && !(i == bracket_start + 1 && bs[bracket_start] == b'^') {
                in_bracket = false;
            }
            i += 1;
            continue;
        }
        if c == b'[' {
            in_bracket = true;
            bracket_start = i + 1;
            out.push(b'[');
            i += 1;
        } else if c == b'\\' && i + 1 < bs.len() {
            let nx = bs[i + 1];
            if !matches!(nx, b'|' | b'(' | b')') {
                out.push(b'\\');
            }
            out.push(nx);
            i += 2;
        } else {
            if matches!(c, b'|' | b'(' | b')' | b'{' | b'}') {
                out.push(b'\\');
            }
            out.push(c);
            i += 1;
        }
    }
    String::from_utf8(out).unwrap_or_else(|_| pat.to_string())
}

fn parse_find_types(v: &str, opt: &str) -> Result<Vec<char>, String> {
    if v.is_empty() {
        return Err(format!("missing argument to {}", opt));
    }
    let mut out = Vec::new();
    for part in v.split(',') {
        let mut cs = part.chars();
        let Some(ch) = cs.next() else {
            return Err(format!("invalid argument to {}", opt));
        };
        if cs.next().is_some() || !matches!(ch, 'b' | 'c' | 'd' | 'p' | 'f' | 'l' | 's' | 'D') {
            return Err(format!("invalid argument `{}' to {}", v, opt));
        }
        out.push(ch);
    }
    Ok(out)
}

fn parse_size_cmp(v: &str) -> Result<(Cmp, u64), String> {
    let (num, unit) = match v.as_bytes().last().copied() {
        Some(c) if c.is_ascii_alphabetic() => (&v[..v.len() - 1], c),
        _ => (v, b'b'),
    };
    let u = match unit {
        b'b' => 512,
        b'c' => 1,
        b'w' => 2,
        b'k' => 1024,
        b'M' => 1024 * 1024,
        b'G' => 1024 * 1024 * 1024,
        _ => return Err(format!("invalid -size type `{}'", unit as char)),
    };
    let (kind, digits) = if let Some(r) = num.strip_prefix('+') {
        (1u8, r)
    } else if let Some(r) = num.strip_prefix('-') {
        (2u8, r)
    } else {
        (0u8, num)
    };
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return Err(format!("Invalid argument `{}' to -size", v));
    }
    let n = digits.parse::<u64>().map_err(|_| format!("Invalid argument `{}' to -size", v))? as f64;
    Ok((match kind { 1 => Cmp::Gt(n), 2 => Cmp::Lt(n), _ => Cmp::Eq(n) }, u))
}

#[cfg(windows)]
fn windows_change_time(native: &Path, follow: bool) -> Option<SystemTime> {
    use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};
    use windows_sys::Win32::Storage::FileSystem::{
        FileBasicInfo, GetFileInformationByHandleEx, FILE_BASIC_INFO, FILE_FLAG_BACKUP_SEMANTICS,
        FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES,
    };
    let flags = FILE_FLAG_BACKUP_SEMANTICS | if follow { 0 } else { FILE_FLAG_OPEN_REPARSE_POINT };
    let file = std::fs::OpenOptions::new().access_mode(FILE_READ_ATTRIBUTES)
        .custom_flags(flags).open(native).ok()?;
    let mut info = FILE_BASIC_INFO::default();
    // SAFETY: the handle is live and the buffer matches the requested information class.
    let ok = unsafe {
        GetFileInformationByHandleEx(file.as_raw_handle(), FileBasicInfo,
            std::ptr::from_mut(&mut info).cast(), std::mem::size_of::<FILE_BASIC_INFO>() as u32)
    };
    if ok == 0 { return None; }
    // FILETIME counts 100 ns intervals from 1601-01-01 UTC.
    let ticks = info.ChangeTime.checked_sub(116_444_736_000_000_000)?;
    let abs = ticks.unsigned_abs();
    let delta = std::time::Duration::new(abs / 10_000_000, (abs % 10_000_000) as u32 * 100);
    if ticks < 0 { SystemTime::UNIX_EPOCH.checked_sub(delta) }
    else { SystemTime::UNIX_EPOCH.checked_add(delta) }
}

fn ctime_of(_native: &Path, m: &std::fs::Metadata, _follow: bool) -> Option<SystemTime> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let secs = m.ctime();
        let nsec = m.ctime_nsec().clamp(0, 999_999_999) as u32;
        if secs >= 0 {
            SystemTime::UNIX_EPOCH.checked_add(std::time::Duration::new(secs as u64, nsec))
        } else {
            let abs = secs.unsigned_abs();
            if nsec == 0 {
                SystemTime::UNIX_EPOCH.checked_sub(std::time::Duration::new(abs, 0))
            } else {
                SystemTime::UNIX_EPOCH.checked_sub(std::time::Duration::new(abs - 1, 1_000_000_000 - nsec))
            }
        }
    }
    #[cfg(windows)]
    {
        windows_change_time(_native, _follow && !m.is_symlink())
            .or_else(|| m.created().ok()).or_else(|| m.modified().ok())
    }
    #[cfg(not(any(unix, windows)))]
    {
        m.modified().ok()
    }
}

fn systime_to_epoch(t: SystemTime) -> (i64, u32) {
    match t.duration_since(SystemTime::UNIX_EPOCH) {
        Ok(d) => (d.as_secs() as i64, d.subsec_nanos()),
        Err(e) => {
            let d = e.duration();
            let ns = d.subsec_nanos();
            if ns == 0 {
                (-(d.as_secs() as i64), 0)
            } else {
                (-(d.as_secs() as i64) - 1, 1_000_000_000 - ns)
            }
        }
    }
}

fn meta_time_epoch(_native: &Path, m: &std::fs::Metadata, _follow: bool, kind: char) -> Option<(i64, u32)> {
    match kind {
        'a' => m.accessed().ok().map(systime_to_epoch),
        'c' => {
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                let secs = m.ctime();
                let nsec = m.ctime_nsec().clamp(0, 999_999_999) as u32;
                Some((secs, nsec))
            }
            #[cfg(not(unix))]
            {
                ctime_of(_native, m, _follow).map(systime_to_epoch)
            }
        }
        'B' => m.created().ok().map(systime_to_epoch),
        _ => m.modified().ok().map(systime_to_epoch),
    }
}

fn parse_perm_spec_bits(spec: &str) -> Result<(u32, u32), String> {
    if spec.is_empty() {
        return Err("invalid mode".into());
    }
    if spec.bytes().all(|b| b.is_ascii_digit()) {
        if !spec.bytes().all(|b| matches!(b, b'0'..=b'7')) {
            return Err("invalid mode".into());
        }
        let val = u32::from_str_radix(spec, 8)
            .ok()
            .filter(|&m| m <= 0o7777)
            .ok_or_else(|| "invalid mode".to_string())?;
        return Ok((val, val));
    }
    let fm = crate::builtins::apply_symbolic_mode(0, spec, 0, false)?;
    let dm = crate::builtins::apply_symbolic_mode(0, spec, 0, true)?;
    Ok((fm & 0o7777, dm & 0o7777))
}

fn parse_perm_arg(v: &str) -> Result<(PermMatch, u32, u32), String> {
    let err = || format!("invalid mode `{}'", v);
    if let Some(rest) = v.strip_prefix('-') {
        let (fm, dm) = parse_perm_spec_bits(rest).map_err(|_| err())?;
        Ok((PermMatch::All, fm, dm))
    } else if let Some(rest) = v.strip_prefix('/') {
        let (fm, dm) = parse_perm_spec_bits(rest).map_err(|_| err())?;
        Ok((PermMatch::Any, fm, dm))
    } else {
        let (fm, dm) = parse_perm_spec_bits(v).map_err(|_| err())?;
        Ok((PermMatch::Exact, fm, dm))
    }
}

#[cfg(unix)]
fn unix_access(native: &Path, mode: libc::c_int) -> bool {
    let Ok(cpath) = std::ffi::CString::new(std::os::unix::ffi::OsStrExt::as_bytes(native.as_os_str())) else {
        return false;
    };
    unsafe { libc::access(cpath.as_ptr(), mode) == 0 }
}

#[cfg(not(unix))]
fn win_is_exec_file(native: &Path, m: &std::fs::Metadata) -> bool {
    if m.is_dir() {
        return true;
    }
    if let Some(ext) = native.extension().and_then(|e| e.to_str()) {
        if matches!(
            ext.to_ascii_lowercase().as_str(),
            "exe" | "cmd" | "bat" | "com" | "ps1" | "sh"
        ) {
            return true;
        }
    }
    if m.is_file() && m.len() >= 2 {
        if let Ok(mut f) = std::fs::File::open(native) {
            let mut hdr = [0u8; 2];
            if f.read_exact(&mut hdr).is_ok() && hdr == *b"#!" {
                return true;
            }
        }
    }
    false
}

#[cfg(not(unix))]
fn win_synth_mode(native: &Path, m: &std::fs::Metadata) -> u32 {
    let ro = m.permissions().readonly();
    if m.is_dir() {
        if ro { 0o555 } else { 0o755 }
    } else {
        let mut mode = 0o444;
        if !ro {
            mode |= 0o200;
        }
        if win_is_exec_file(native, m) {
            mode |= 0o111;
        }
        mode
    }
}

#[cfg(not(unix))]
fn win_access_check<F: FnOnce(&std::fs::Metadata) -> bool>(
    native: &Path,
    depth: usize,
    info: &mut EntryMeta,
    ctx: &Ctx<'_>,
    f: F,
) -> bool {
    if info.ft.is_some_and(|ft| ft.is_symlink()) {
        return std::fs::metadata(native).ok().is_some_and(|m| f(&m));
    }
    let Ok(m) = info.meta(native, depth, ctx) else {
        return false;
    };
    if m.file_type().is_symlink() {
        return std::fs::metadata(native).ok().is_some_and(|tm| f(&tm));
    }
    f(m)
}

fn check_execdir_path(action: &str) -> Result<(), String> {
    let Some(path) = std::env::var_os("PATH") else { return Ok(()) };
    for dir in crate::shell::split_path_list(&path.to_string_lossy()) {
        // On Windows, MSYS2/Git Bash maps bare drive entries (`C:`) in system PATH to `/c`.
        let win_drive = cfg!(windows)
            && dir.len() == 2
            && dir.as_bytes()[0].is_ascii_alphabetic()
            && dir.as_bytes()[1] == b':';
        if dir.starts_with('/') || Path::new(&dir).is_absolute() || win_drive { continue; }
        let entry = if dir.is_empty() || dir == "." {
            "current directory".to_owned()
        } else {
            format!("relative path ‘{dir}’")
        };
        return Err(format!("The {entry} is included in the PATH environment variable, which is insecure in combination with the {action} action of find.  Please remove that entry from $PATH"));
    }
    Ok(())
}

struct Parser<'a> {
    a: &'a [String],
    i: usize,
    cwd: &'a Path,
    tz: Option<&'a str>,
    maxdepth: Option<usize>,
    mindepth: usize,
    depth_first: bool,
    explicit_depth: bool,
    has_prune: bool,
    has_owner: bool,
    has_delete: bool,
    has_action: bool,
    daystart: bool,
    outputs: Vec<std::io::BufWriter<std::fs::File>>,
    follow: FollowMode,
    xdev: bool,
    regextype: RegexType,
    c_locale: bool,
    depth: usize,
}

impl<'a> Parser<'a> {
    fn comma(&mut self) -> Result<E, String> {
        let mut terms = vec![self.or()?];
        while self.i < self.a.len() && self.a[self.i] == "," {
            self.i += 1;
            terms.push(self.or()?);
        }
        Ok(if terms.len() == 1 { terms.pop().unwrap() } else { E::Comma(terms) })
    }
    fn or(&mut self) -> Result<E, String> {
        let mut terms = vec![self.and()?];
        while self.i < self.a.len() && (self.a[self.i] == "-o" || self.a[self.i] == "-or") {
            self.i += 1;
            terms.push(self.and()?);
        }
        Ok(if terms.len() == 1 { terms.pop().unwrap() } else { E::Or(terms) })
    }
    fn and(&mut self) -> Result<E, String> {
        let mut terms = vec![self.not()?];
        loop {
            if self.i >= self.a.len() || self.a[self.i] == "-o" || self.a[self.i] == "-or" || self.a[self.i] == "," || self.a[self.i] == ")" {
                break;
            }
            if self.a[self.i] == "-a" || self.a[self.i] == "-and" {
                self.i += 1;
            }
            terms.push(self.not()?);
        }
        Ok(if terms.len() == 1 { terms.pop().unwrap() } else { E::And(terms) })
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
    fn reference_time(&self, name: &str, kind: char) -> Result<(i64, u32), String> {
        let path = crate::path::resolve(self.cwd, name);
        let follow = self.follow != FollowMode::Never;
        let m = if follow {
            match std::fs::metadata(&path) {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => std::fs::symlink_metadata(&path),
                result => result,
            }
        } else {
            std::fs::symlink_metadata(&path)
        }.map_err(|err| format!("‘{}’: {}", name, crate::shell::io_err_text(&err)))?;
        meta_time_epoch(&path, &m, follow && !m.is_symlink(), kind)
            .ok_or_else(|| format!("cannot obtain timestamp of ‘{}’", name))
    }
    fn prim(&mut self) -> Result<E, String> {
        let t = match self.a.get(self.i) {
            Some(t) => t.clone(),
            None => return Err("expected an expression".into()),
        };
        self.has_owner |= matches!(t.as_str(), "-user" | "-group" | "-uid" | "-gid" | "-nouser" | "-nogroup");
        self.has_delete |= t == "-delete";
        let e = match t.as_str() {
            "(" => {
                if self.depth >= 128 {
                    return Err("expression nested too deeply".into());
                }
                self.i += 1;
                self.depth += 1;
                let e = self.comma();
                self.depth -= 1;
                let e = e?;
                if self.a.get(self.i).map(|s| s.as_str()) != Some(")") {
                    return Err("invalid expression; you have too many '('".into());
                }
                e
            }
            "-name" | "-iname" | "-lname" | "-ilname" => {
                let v = self.arg(&t)?;
                let mut p = pattern::compile_fnmatch(&v);
                p.nocase = t.starts_with("-i");
                p.c_locale = self.c_locale;
                if t.ends_with("lname") { E::LinkName(p) } else { E::Name(p, false) }
            }
            "-path" | "-ipath" | "-wholename" | "-iwholename" => {
                let v = self.arg(&t)?;
                let mut p = pattern::compile_fnmatch(&v);
                p.nocase = t.starts_with("-i");
                p.c_locale = self.c_locale;
                E::Path(p, false)
            }
            "-regextype" => {
                let v = self.arg(&t)?;
                self.regextype = match v.as_str() {
                    "emacs" | "findutils-default" => RegexType::Emacs,
                    "posix-minimal-basic" => RegexType::MinimalBre,
                    "posix-basic" | "grep" | "sed" | "ed" => RegexType::Bre,
                    "posix-extended" | "posix-egrep" | "egrep" | "posix-awk" | "gnu-awk" => RegexType::Ere,
                    "awk" => RegexType::Awk,
                    _ => return Err(format!("Unknown regular expression type {}; valid types are 'emacs', 'posix-basic', 'posix-minimal-basic', 'posix-extended'.", v)),
                };
                E::True
            }
            "-regex" | "-iregex" => {
                let v = self.arg(&t)?;
                let ere = match self.regextype {
                    RegexType::Emacs => emacs_to_ere(&v),
                    RegexType::Bre => crate::applets::grep::bre_to_ere(&v),
                    RegexType::MinimalBre | RegexType::Awk => {
                        let minimal = self.regextype == RegexType::MinimalBre;
                        let mut ere = String::new();
                        let mut chars = v.chars();
                        while let Some(c) = chars.next() {
                            if c == '\\' {
                                let Some(next) = chars.next() else { ere.push(c); break };
                                // Minimal BRE supports groups and intervals but not GNU \+, \? or \|.
                                if !minimal || !"(){}".contains(next) { ere.push(c); }
                                ere.push(next);
                            } else {
                                // Traditional awk has no interval operator.
                                if "{}".contains(c) || (minimal && "+?()|".contains(c)) { ere.push('\\'); }
                                ere.push(c);
                            }
                        }
                        ere
                    }
                    RegexType::Ere => v,
                };
                if super::sed::has_backref(&ere) {
                    E::Backref(Box::new(super::sed::BackrefRegex::compile_ere(&ere, t == "-iregex", self.c_locale, false)?))
                } else {
                    let body = super::grep::grep_ere_to_rust(&ere, self.c_locale);
                    let flags = match (t == "-iregex", self.c_locale) {
                        (true, true) => "(?i-u)",
                        (true, false) => "(?i)",
                        (false, true) => "(?-u)",
                        (false, false) => "",
                    };
                    let src = format!("{}^(?:{})$", flags, body);
                    E::Regex(regex::bytes::Regex::new(&src).map_err(|e| e.to_string())?)
                }
            }
            "-type" => {
                let v = self.arg(&t)?;
                E::Type(parse_find_types(&v, "-type")?)
            }
            "-xtype" => {
                let v = self.arg(&t)?;
                E::XType(parse_find_types(&v, "-xtype")?)
            }
            "-samefile" => {
                let v = self.arg(&t)?;
                let path = crate::path::resolve(self.cwd, &v);
                let follow = self.follow != FollowMode::Never && path.metadata().is_ok();
                let (dev, ino, _) = super::fs_ops::file_id_nlink(&path, follow)
                    .ok_or_else(|| format!("‘{}’: cannot stat reference file", v))?;
                E::SameFile(dev, ino)
            }
            "-inum" => {
                let v = self.arg(&t)?;
                let (order, digits) = match v.as_bytes().first() {
                    Some(b'+') => (std::cmp::Ordering::Greater, &v[1..]),
                    Some(b'-') => (std::cmp::Ordering::Less, &v[1..]),
                    _ => (std::cmp::Ordering::Equal, v.as_str()),
                };
                let n = digits.parse::<u64>().ok().filter(|_| !digits.starts_with('+'))
                    .ok_or_else(|| format!("non-numeric argument to -inum: '{}'", v))?;
                E::Inum(order, n)
            }
            "-links" => {
                let v = self.arg(&t)?;
                let n = v.strip_prefix(['+', '-']).unwrap_or(&v).parse::<u64>()
                    .map_err(|_| format!("non-numeric argument to -links: '{}'", v))? as f64;
                E::Links(match v.as_bytes()[0] {
                    b'+' => Cmp::Gt(n),
                    b'-' => Cmp::Lt(n),
                    _ => Cmp::Eq(n),
                })
            }
            "-size" => {
                let v = self.arg(&t)?;
                let (cmp, u) = parse_size_cmp(&v)?;
                E::Size(cmp, u)
            }
            "-daystart" => { self.daystart = true; E::True }
            "-mtime" | "-atime" | "-ctime" | "-mmin" | "-amin" | "-cmin" => {
                let v = self.arg(&t)?;
                let unit = if t.ends_with("min") { 60 } else { 86400 };
                E::Time(Cmp::parse(&v).ok_or_else(|| format!("invalid argument `{}' to `{}'", v, t))?, unit, t.chars().nth(1).unwrap(), self.daystart)
            }
            "-newer" | "-anewer" | "-cnewer" => {
                let v = self.arg(&t)?;
                let x = match t.as_str() {
                    "-anewer" => 'a',
                    "-cnewer" => 'c',
                    _ => 'm',
                };
                E::Newer(x, self.reference_time(&v, 'm')?)
            }
            s if s.starts_with("-newer") && s.len() == 8 => {
                let bs = s.as_bytes();
                let x = bs[6] as char;
                let y = bs[7] as char;
                if !matches!(x, 'a' | 'm' | 'c' | 'B') || !matches!(y, 'a' | 'm' | 'c' | 'B' | 't') {
                    return Err(format!("unknown predicate `{}'", t));
                }
                let v = self.arg(&t)?;
                let ref_ts = if y == 't' {
                    crate::applets::sys_ops::parse_date_with_tz(&v, None, self.tz, false)
                        .map_err(|_| format!("I cannot figure out how to interpret `{}' as a date or time", v))?
                } else {
                    self.reference_time(&v, y)?
                };
                E::Newer(x, ref_ts)
            }
            "-perm" => {
                let v = self.arg(&t)?;
                let (kind, fm, dm) = parse_perm_arg(&v)?;
                E::Perm(kind, fm, dm)
            }
            "-readable" => E::Readable,
            "-writable" => E::Writable,
            "-executable" => E::Executable,
            "-empty" => E::Empty,
            "-true" => E::True,
            "-false" => E::False,
            "-print" | "-print0" | "-printf" | "-ls" | "-fprint" | "-fprint0" | "-fprintf" | "-fls" => {
                self.has_action = true;
                let file = if t.starts_with("-f") {
                    let path = self.arg(&t)?;
                    let file = std::fs::File::create(crate::path::resolve(self.cwd, &path))
                        .map_err(|e| format!("{}: {}", path, crate::shell::io_err_text(&e)))?;
                    self.outputs.push(std::io::BufWriter::new(file));
                    Some(self.outputs.len() - 1)
                } else { None };
                if t.ends_with("printf") {
                    let fmt = self.arg(&t)?;
                    let numeric_size = validate_find_printf(&fmt)?;
                    E::Printf(file, fmt, numeric_size)
                } else if t.ends_with("ls") {
                    E::Ls(file)
                } else {
                    E::Print(file, t.ends_with('0'))
                }
            }
            "-delete" => {
                self.has_action = true;
                self.depth_first = true;
                E::Delete
            }
            "-prune" => { self.has_prune = true; E::Prune },
            "-quit" => E::Quit,
            "-exec" | "-execdir" | "-ok" | "-okdir" => {
                self.has_action = true;
                let confirm = t == "-ok" || t == "-okdir";
                let in_dir = t == "-execdir" || t == "-okdir";
                if in_dir { check_execdir_path(&t)?; }
                let mut cmd = vec![];
                let mut plus = false;
                loop {
                    self.i += 1;
                    match self.a.get(self.i) {
                        None => return Err(format!("missing argument to `{}'", t)),
                        Some(s) if s == ";" => break,
                        Some(s) if !confirm && s == "+" && cmd.last().map(|x: &String| x == "{}").unwrap_or(false) => {
                            if cmd[..cmd.len() - 1].iter().any(|x| x.contains("{}")) {
                                return Err(format!("only one instance of {{}} is supported with {} ... +", t));
                            }
                            plus = true;
                            break;
                        }
                        Some(s) => cmd.push(s.clone()),
                    }
                }
                if cmd.is_empty() {
                    return Err(format!("missing argument to `{}'", t));
                }
                E::Exec { id: self.i, cmd, plus, confirm, in_dir }
            }
            "-maxdepth" | "-mindepth" => {
                let v = self.arg(&t)?;
                let n: usize = v.parse().ok().filter(|_| v.bytes().all(|c| c.is_ascii_digit())).ok_or_else(|| format!("Expected a positive decimal integer argument to {}, but got `{}'", t, v))?;
                if t == "-maxdepth" {
                    self.maxdepth = Some(n);
                } else {
                    self.mindepth = n;
                }
                E::True
            }
            "-depth" | "-d" => {
                self.explicit_depth = true;
                self.depth_first = true;
                E::True
            }
            "-follow" => {
                self.follow = FollowMode::Always;
                E::True
            }
            "-xdev" | "-mount" => {
                self.xdev = true;
                E::True
            }
            "-noleaf" | "-nowarn" | "-warn" | "-ignore_readdir_race" => E::True,
            "-nouser" | "-nogroup" => E::Owner { user: t == "-nouser", id: None },
            "-uid" | "-gid" => {
                let v = self.arg(&t)?;
                let digits = v.strip_prefix(['+', '-']).unwrap_or(&v);
                let cmp = Cmp::parse(&v).filter(|_| digits.bytes().all(|b| b.is_ascii_digit()))
                    .ok_or_else(|| format!("non-numeric argument to {t}: '{v}'"))?;
                E::Owner { user: t == "-uid", id: Some(cmp) }
            }
            "-user" | "-group" => {
                let v = self.arg(&t)?;
                let user = t == "-user";
                if let Ok(id) = v.parse::<u32>() {
                    E::Owner { user, id: Some(Cmp::Eq(id as f64)) }
                } else {
                    #[cfg(unix)]
                    {
                        let id = account_id(user, &v).ok_or_else(|| format!("unknown {} '{v}'", &t[1..]))?;
                        E::Owner { user, id: Some(Cmp::Eq(id as f64)) }
                    }
                    #[cfg(not(unix))]
                    { E::False }
                }
            }
            "-fstype" => {
                let _ = self.arg(&t)?;
                return Err(format!("unsupported predicate `{}'", t));
            }
            _ => return Err(format!("unknown predicate `{}'", t)),
        };
        self.i += 1;
        Ok(e)
    }
}

pub fn main(args: Vec<String>) -> i32 {
    let io = crate::shell::Io::from_std();
    let cwd = std::env::current_dir().unwrap_or_default();
    let ctx = crate::applets::env_applet_ctx("find");
    run_inproc_with_ctx(args, &io, cwd, ctx.as_deref())
}

#[inline(never)]
pub fn run_inproc_with_ctx(args: Vec<String>, io: &crate::shell::Io, cwd: std::path::PathBuf, ctx: Option<&str>) -> i32 {
    let Some(out_fd) = io.fds[1].as_deref() else { return 1 };
    let (c_locale, tz) = match ctx {
        Some(s) => match s.split_once('\0') {
            Some((loc, tz_s)) => (loc == "C", if tz_s.is_empty() { None } else { Some(tz_s.to_string()) }),
            None => (s == "C", None),
        },
        None => (false, None),
    };
    run_common(args, out_fd, io, &cwd, c_locale, tz)
}

fn run_common<'a>(args: Vec<String>, out_fd: &'a std::fs::File, io: &'a crate::shell::Io, cwd: &Path, c_locale: bool, tz: Option<String>) -> i32 {
    let mut i = 0;
    let mut follow = FollowMode::Never;
    while i < args.len() {
        match args[i].as_str() {
            "-L" => follow = FollowMode::Always,
            "-H" => follow = FollowMode::CommandLine,
            "-P" => follow = FollowMode::Never,
            "--" => {
                i += 1;
                break;
            }
            _ => break,
        }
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
    let mut p = Parser { a: rest, i: 0, cwd, tz: tz.as_deref(), maxdepth: None, mindepth: 0, depth_first: false, explicit_depth: false, has_prune: false, has_owner: false, has_delete: false, has_action: false, daystart: false, outputs: vec![], follow, xdev: false, regextype: RegexType::Emacs, c_locale, depth: 0 };
    let mut expr = if rest.is_empty() {
        E::True
    } else {
        match p.comma() {
            Ok(e) => e,
            Err(m) => {
                io.errf(format_args!("find: {}\n", m));
                return 1;
            }
        }
    };
    if p.i < rest.len() {
        io.errf(format_args!("find: paths must precede expression: `{}'\n", rest[p.i]));
        return 1;
    }
    // Preserve the deletion safeguard across platforms. A synthetic owner
    // (notably UID/GID zero on Windows) must never authorize deletion.
    if p.has_owner && p.has_delete {
        io.err("find: cannot combine ownership predicates with -delete\n");
        return 1;
    }
    if p.depth_first && !p.explicit_depth && p.has_prune {
        io.err("find: -delete implies -depth, so -prune cannot protect subdirectories; use -depth explicitly to proceed\n");
        return 1;
    }
    if !p.has_action {
        expr = E::And(vec![expr, E::Print(None, false)]);
    }
    let mut ctx = Ctx {
        outputs: std::mem::take(&mut p.outputs),
        out: std::io::BufWriter::with_capacity(64 * 1024, out_fd),
        io,
        status: 0,
        quit: false,
        cwd,
        plus_batches: vec![],
        now: SystemTime::now(),
        follow: p.follow,
        xdev: p.xdev,
        root_dev: None,
        ancestors: vec![],
        tz: tz.clone(),
        #[cfg(windows)]
        want_win_meta: expr_needs_meta(&expr),
    };
    let mut disp_buf = String::with_capacity(256);
    for root in &paths {
        // Windows command-line bytes can be CP936 (including a DBCS 0x5c).
        // Unix operands already use the shell's reversible byte encoding.
        #[cfg(windows)]
        let decoded = crate::path::decode_path(root);
        #[cfg(windows)]
        let root_disp = crate::shell::encode_raw_cow(decoded.as_bytes());
        #[cfg(windows)]
        let root_disp = root_disp.as_ref();
        #[cfg(unix)]
        let root_disp = root.as_str();
        let native = crate::path::resolve(cwd, root);
        // A trailing slash resolves the command-line link as a directory,
        // without changing the policy for its children or the next operand.
        let slash = root_disp.ends_with('/');
        ctx.follow = if slash && p.follow == FollowMode::Never { FollowMode::CommandLine } else { p.follow };
        let root_meta = match if slash { std::fs::metadata(&native) } else { ctx.meta(&native, 0) } {
            Ok(m) => m,
            Err(err) => {
                let msg = if link_loop(&err) { "Too many levels of symbolic links" } else { "No such file or directory" };
                ctx.errf(format_args!("find: ‘{}’: {}\n", root_disp, msg));
                ctx.status = 1;
                continue;
            }
        };
        ctx.root_dev = if ctx.xdev { Some(fs_dev_of(&native, &root_meta)) } else { None };
        disp_buf.clear();
        disp_buf.push_str(&root_disp);
        let mut info = EntryMeta::from_meta(root_meta);
        visit(root_disp, &mut disp_buf, &native, 0, &mut info, &expr, &p, &mut ctx);
        if ctx.quit {
            break;
        }
    }
    if !ctx.quit || ctx.status == 0 {
        ctx.flush_output();
    }
    let batches = std::mem::take(&mut ctx.plus_batches);
    for (_, mut argv, files, dir_opt) in batches {
        // The parser requires "{}" immediately before "+". Budget for the
        // flash-sh wrapper, quoting and UTF-16 expansion just as xargs does.
        argv.pop();
        let fixed = argv.len();
        let (byte_limit, win_limit) = super::xargs::os_arg_limits();
        let limit = if cfg!(windows) { win_limit } else { byte_limit };
        let cost = |s: &str| if cfg!(windows) { super::xargs::arg_utf16_cost(s) } else { s.len() + 1 };
        let base: usize = argv.iter().map(|s| cost(s)).sum();
        let mut used = base;
        for file in files {
            let len = cost(&file);
            if used + len > limit && argv.len() > fixed {
                if run_cmd_in(&argv, dir_opt.as_deref()) != 0 { ctx.status = 1; }
                argv.truncate(fixed);
                used = base;
            }
            if used + len > limit {
                ctx.errf(format_args!("find: argument list too long\n"));
                ctx.status = 1;
                continue;
            }
            used += len;
            argv.push(file);
        }
        if argv.len() > fixed && run_cmd_in(&argv, dir_opt.as_deref()) != 0 {
            ctx.status = 1;
        }
    }
    ctx.status
}

struct ChildEnt {
    name: String,
    ft: Option<std::fs::FileType>,
    meta: Option<std::io::Result<std::fs::Metadata>>,
}

#[allow(clippy::too_many_arguments)]
fn visit(
    root: &str,
    disp_buf: &mut String,
    native: &Path,
    depth: usize,
    info: &mut EntryMeta,
    e: &E,
    p: &Parser,
    ctx: &mut Ctx<'_>,
) {
    if ctx.quit {
        return;
    }
    // Under -L (or any followed entry below depth 0), GNU find detects symlink directory loops
    // before evaluating predicates or applying -maxdepth, emitting a diagnostic and skipping the entry.
    if depth > 0 && ctx.follow_at(depth) && info.ft.is_none_or(|ft| ft.is_symlink())
        && info.meta(native, depth, ctx).is_err_and(link_loop)
    {
        ctx.errf(format_args!("find: ‘{}’: Too many levels of symbolic links\n", disp_buf));
        ctx.status = 1;
        return;
    }
    let mut pre_canon: Option<std::path::PathBuf> = None;
    if depth > 0 && ctx.follow_at(depth) && info.is_dir(native, depth, ctx) {
        if let Ok(c) = std::fs::canonicalize(native) {
            if ctx.ancestors.contains(&c) {
                ctx.errf(format_args!("find: File system loop detected; ‘{}’ is part of the same file system loop.\n", disp_buf));
                ctx.status = 1;
                return;
            }
            pre_canon = Some(c);
        }
    }
    let mut pruned = false;
    let in_range = depth >= p.mindepth;
    if !p.depth_first && in_range {
        let (_, pr) = eval(e, root, disp_buf.as_str(), native, depth, info, ctx);
        pruned = pr;
    }
    let can_descend = !pruned && !ctx.quit && p.maxdepth.is_none_or(|m| depth < m);
    let is_dir = can_descend && info.is_dir(native, depth, ctx);
    let cross_dev = is_dir
        && ctx.xdev
        && depth > 0
        && ctx.root_dev.as_ref().is_some_and(|rd| info.meta(native, depth, ctx).is_ok_and(|m| fs_dev_of(native, m) != *rd));
    if is_dir && !cross_dev {
        let canon = pre_canon.or_else(|| if ctx.follow != FollowMode::Never { std::fs::canonicalize(native).ok() } else { None });
        let cycle = canon.as_ref().is_some_and(|c| ctx.ancestors.contains(c));
        if cycle {
            ctx.errf(format_args!("find: File system loop detected; ‘{}’ is part of the same file system loop.\n", disp_buf));
            ctx.status = 1;
        } else {
            if let Some(c) = canon.clone() {
                ctx.ancestors.push(c);
            }
            let mut children: Vec<ChildEnt> = match std::fs::read_dir(native) {
                Ok(rd) => rd
                    .flatten()
                    .map(|x| {
                        let name = crate::shell::encode_os_str(&x.file_name(), false);
                        let ft = x.file_type().ok();
                        #[cfg(windows)]
                        let meta = if ctx.want_win_meta && ft.is_some_and(|t| !t.is_symlink()) {
                            Some(x.metadata())
                        } else {
                            None
                        };
                        #[cfg(not(windows))]
                        let meta = None;
                        ChildEnt { name, ft, meta }
                    })
                    .collect(),
                Err(err) => {
                    ctx.errf(format_args!("find: ‘{}’: {}\n", disp_buf, crate::shell::io_err_text(&err)));
                    ctx.status = 1;
                    vec![]
                }
            };
            crate::applets::sort_cold(&mut children, |a, b| a.name.cmp(&b.name));
            let dlen = disp_buf.len();
            let d_need_sep = !disp_buf.ends_with('/');
            for ch in children {
                if d_need_sep {
                    disp_buf.push('/');
                }
                disp_buf.push_str(&ch.name);
                let child = crate::path::win_verbatim_if_trailing(crate::path::join_raw(native, &ch.name));
                let mut child_info = EntryMeta { ft: ch.ft, meta: ch.meta };
                visit(root, disp_buf, &child, depth + 1, &mut child_info, e, p, ctx);
                disp_buf.truncate(dlen);
                if ctx.quit {
                    break;
                }
            }
            if canon.is_some() {
                ctx.ancestors.pop();
            }
        }
    }
    if p.depth_first && in_range && !ctx.quit {
        eval(e, root, disp_buf.as_str(), native, depth, info, ctx);
    }
}

fn printf_basename(disp: &str) -> &str {
    // GNU find %f retains exactly one trailing slash if present.
    let trimmed = disp.trim_end_matches('/');
    if trimmed.is_empty() {
        return "/";
    }
    let start = trimmed.rfind('/').map_or(0, |pos| pos + 1);
    &disp[start..(trimmed.len() + 1).min(disp.len())]
}

fn basename(disp: &str) -> String {
    let t = disp.trim_end_matches('/');
    if t.is_empty() {
        return "/".into();
    }
    t.rsplit('/').next().unwrap_or(t).to_string()
}

fn matches_name(p: &pattern::Pattern, name: &str) -> bool {
    if p.c_locale { p.matches_bytes(name) } else { p.matches(name) }
}

/// Returns (result, prune)
fn eval(e: &E, root: &str, disp: &str, native: &Path, depth: usize, info: &mut EntryMeta, ctx: &mut Ctx<'_>) -> (bool, bool) {
    match e {
        E::Comma(terms) | E::And(terms) | E::Or(terms) => {
            let mut result = false;
            let mut prune = false;
            for term in terms {
                let (matched, skip) = eval(term, root, disp, native, depth, info, ctx);
                result = matched;
                prune |= skip;
                if ctx.quit || (!result && matches!(e, E::And(_))) || (result && matches!(e, E::Or(_))) {
                    break;
                }
            }
            (result, prune)
        }
        E::Not(a) => {
            let (r, p) = eval(a, root, disp, native, depth, info, ctx);
            (!r, p)
        }
        E::True => (true, false),
        E::False => (false, false),
        E::Prune => (true, true),
        E::Quit => {
            ctx.quit = true;
            (true, false)
        }
        E::Name(p, _) => (matches_name(p, &basename(disp)), false),
        E::Path(p, _) => (matches_name(p, disp), false),
        E::LinkName(p) => {
            let matched = info.file_type(native, depth, ctx).is_some_and(|ft| ft.is_symlink())
                && std::fs::read_link(native).is_ok_and(|target| matches_name(p, &link_target(&target)));
            (matched, false)
        }
        E::Backref(r) => match r.full_span(&crate::shell::decode_raw_bytes(disp)) {
            Ok(span) => (span.is_some(), false),
            Err(msg) => {
                ctx.errf(format_args!("find: {}\n", msg));
                ctx.status = 1;
                ctx.quit = true;
                (false, false)
            }
        },
        E::Regex(r) => (r.is_match(&crate::shell::decode_raw_bytes(disp)), false),
        E::Type(ts) => {
            let Some(ft) = info.file_type(native, depth, ctx) else {
                return (false, false);
            };
            (ts.contains(&ftype_char_ft(ft)), false)
        }
        E::XType(ts) => {
            // Opposite of -type regarding symlink dereferencing; for non-symlinks both are identical.
            // At depth 0 under -H/-L, info.ft came from dereferenced fs::metadata, so never short-circuit there.
            if depth > 0 {
                if let Some(ft) = info.ft {
                    if !ft.is_symlink() {
                        return (ts.contains(&ftype_char_ft(ft)), false);
                    }
                }
            }
            let m = if ctx.follow_at(depth) {
                std::fs::symlink_metadata(native)
            } else {
                match std::fs::metadata(native) {
                    Err(err) if link_loop(&err) => {
                        ctx.errf(format_args!("find: ‘{}’: Too many levels of symbolic links\n", disp));
                        ctx.status = 1;
                        return (false, false);
                    }
                    Err(_) => std::fs::symlink_metadata(native),
                    ok => ok,
                }
            };
            let m = match m {
                Ok(m) => m,
                Err(_) => return (false, false),
            };
            (ts.contains(&ftype_char(&m)), false)
        }
        E::Links(_) | E::Inum(..) | E::SameFile(..) => {
            #[cfg(unix)]
            let id = {
                use std::os::unix::fs::MetadataExt;
                info.meta(native, depth, ctx).ok().map(|m| (m.dev(), m.ino(), m.nlink()))
            };
            #[cfg(not(unix))]
            let id = {
                let follow = ctx.follow_at(depth) && info.file_type(native, depth, ctx).is_some_and(|ft| !ft.is_symlink());
                super::fs_ops::file_id_nlink(native, follow)
            };
            let Some((dev, ino, links)) = id else {
                ctx.errf(format_args!("find: cannot determine file identity of '{}'\n", disp));
                ctx.status = 1;
                return (false, false);
            };
            let matched = match e {
                E::Links(cmp) => cmp.test(links as f64),
                E::Inum(order, n) => ino.cmp(n) == *order,
                E::SameFile(d, i) => (dev, ino) == (*d, *i),
                _ => unreachable!(),
            };
            (matched, false)
        }
        E::Owner { user, id } => {
            #[cfg(unix)]
            let actual = {
                use std::os::unix::fs::MetadataExt;
                let Ok(m) = info.meta(native, depth, ctx) else { return (false, false) };
                if *user { m.uid() } else { m.gid() }
            };
            #[cfg(not(unix))]
            let actual = 0u32; // Same numeric fallback as %U and %G.
            let matched = match id {
                Some(cmp) => cmp.test(actual as f64),
                #[cfg(unix)]
                None => account_name(*user, actual).is_none(),
                #[cfg(not(unix))]
                None => { let _ = user; false }
            };
            (matched, false)
        }
        E::Size(cmp, unit) => {
            let len = info.meta(native, depth, ctx).map(|m| {
                // NTFS reports directory index bytes for explicit roots but zero for DirEntry.
                if cfg!(windows) && m.is_dir() { 0 } else { m.len() }
            }).unwrap_or(0);
            let v = len.div_ceil(*unit);
            (cmp.test(v as f64), false)
        }
        E::Time(cmp, unit, kind, daystart) => {
            let m = match info.meta(native, depth, ctx) {
                Ok(m) => m,
                Err(_) => return (false, false),
            };
            let t = match kind {
                'a' => m.accessed().ok(),
                'c' => ctime_of(native, m, ctx.follow_at(depth)),
                _ => m.modified().ok(),
            };
            let Some(t) = t else {
                return (false, false);
            };
            let age = if *daystart {
                let now = systime_to_epoch(ctx.now).0;
                let (off, _, _) = super::sys_ops::resolve_tz_at(ctx.tz.as_deref(), false, now);
                let midnight = (now + off).div_euclid(86400) * 86400;
                let (secs, ns) = systime_to_epoch(t);
                let (then_off, _, _) = super::sys_ops::resolve_tz_at(ctx.tz.as_deref(), false, secs);
                // Both minute and day tests count back from the end of
                // the current local day. Apply -daystart only to later tests.
                (midnight + 86400 - secs - then_off) as f64 - ns as f64 / 1e9
            } else {
                match ctx.now.duration_since(t) {
                    Ok(d) => d.as_secs_f64(),
                    Err(e) => -e.duration().as_secs_f64(),
                }
            };
            // Signed tests compare the actual age against a threshold. Only
            // equality selects a whole unit, ending at n for minutes and
            // starting at n for days. Keep fractional arguments intact.
            let age = age / *unit as f64;
            let minute = *unit == 60;
            let yes = match *cmp {
                Cmp::Lt(n) => age < n,
                Cmp::Gt(n) => if minute { age > n } else { age >= n + 1.0 },
                Cmp::Eq(n) => if minute { age > n - 1.0 && age <= n } else { age >= n && age < n + 1.0 },
            };
            (yes, false)
        }
        E::Newer(kind, ref_ts) => {
            let ts = info.meta(native, depth, ctx).ok().and_then(|m| meta_time_epoch(native, m, ctx.follow_at(depth), *kind));
            (ts.is_some_and(|t| t > *ref_ts), false)
        }
        E::Perm(kind, fm, dm) => {
            let Ok(m) = info.meta(native, depth, ctx) else {
                return (false, false);
            };
            let target = if m.is_dir() { *dm } else { *fm };
            let mode = file_mode(native, m);
            let ok = match kind {
                PermMatch::Exact => mode == target,
                PermMatch::All => (mode & target) == target,
                PermMatch::Any => target == 0 || (mode & target) != 0,
            };
            (ok, false)
        }
        E::Readable => {
            #[cfg(unix)]
            let ok = unix_access(native, libc::R_OK);
            #[cfg(not(unix))]
            let ok = win_access_check(native, depth, info, ctx, |m| {
                if m.is_dir() {
                    std::fs::read_dir(native).is_ok()
                } else {
                    std::fs::File::open(native).is_ok()
                }
            });
            (ok, false)
        }
        E::Writable => {
            #[cfg(unix)]
            let ok = unix_access(native, libc::W_OK);
            #[cfg(not(unix))]
            let ok = win_access_check(native, depth, info, ctx, |m| !m.permissions().readonly());
            (ok, false)
        }
        E::Executable => {
            #[cfg(unix)]
            let ok = unix_access(native, libc::X_OK);
            #[cfg(not(unix))]
            let ok = win_access_check(native, depth, info, ctx, |m| win_is_exec_file(native, m));
            (ok, false)
        }
        E::Empty => {
            let Ok(m) = info.meta(native, depth, ctx) else { return (false, false) };
            if m.is_dir() {
                match std::fs::read_dir(native).and_then(|mut entries| entries.next().transpose()) {
                    Ok(entry) => (entry.is_none(), false),
                    Err(err) => {
                        ctx.errf(format_args!("find: ‘{}’: {}\n", disp, crate::shell::io_err_text(&err)));
                        ctx.status = 1;
                        (false, false)
                    }
                }
            } else {
                (m.is_file() && m.len() == 0, false)
            }
        }
        E::Print(file, zero) => {
            let out = ctx.output(*file);
            if let Err(e) = out.write_all(&crate::shell::decode_raw_bytes(disp))
                .and_then(|_| out.write_all(if *zero { b"\0" } else { b"\n" }))
            {
                ctx.output_failed(e);
                return (false, false);
            }
            (true, false)
        }
        E::Printf(file, fmt, numeric_size) => {
            let bytes = find_printf(fmt, *numeric_size, root, disp, native, depth, info, ctx);
            if let Err(e) = ctx.output(*file).write_all(&bytes) {
                ctx.output_failed(e);
                return (false, false);
            }
            (true, false)
        }
        E::Ls(file) => {
            let Ok(m) = info.meta(native, depth, ctx) else { return (false, false) };
            if let Err(e) = list_entry(native, disp, m, ctx, *file) {
                ctx.output_failed(e);
                return (false, false);
            }
            (true, false)
        }
        E::Delete => {
            let (is_real_dir, is_sym) = match info.ft {
                Some(ft) => (ft.is_dir(), ft.is_symlink()),
                None => match std::fs::symlink_metadata(native) {
                    Ok(m) => (m.file_type().is_dir(), m.file_type().is_symlink()),
                    Err(_) => (false, false),
                },
            };
            if depth == 0 {
                if disp == "." { return (true, false); }
                let dot = matches!(disp.trim_end_matches('/').rsplit('/').next(), Some("." | ".."));
                let cwd = is_real_dir && (native == ctx.cwd
                    || native.canonicalize().is_ok_and(|p| ctx.cwd.canonicalize().is_ok_and(|cwd| cwd == p)));
                if dot || cwd {
                    ctx.errf(format_args!("find: cannot delete ‘{}’: Invalid argument\n", disp));
                    ctx.status = 1;
                    return (false, false);
                }
            }
            let r = if is_real_dir {
                super::fs_ops::remove_dir_entry(native)
            } else {
                std::fs::remove_file(native).or_else(|e| {
                    // On Windows, a directory symlink / junction is removed via remove_dir (removes the link only).
                    if cfg!(windows) && is_sym {
                        super::fs_ops::remove_dir_entry(native)
                    } else {
                        Err(e)
                    }
                })
            };
            if let Err(err) = r {
                ctx.errf(format_args!("find: cannot delete ‘{}’: {}\n", disp, crate::shell::io_err_text(&err)));
                ctx.status = 1;
                return (false, false);
            }
            (true, false)
        }
        E::Exec { id, cmd, plus, confirm, in_dir } => {
            if *confirm {
                if !ctx.confirm(format_args!("< {} ... {} > ? ", cmd.first().map(|s| s.as_str()).unwrap_or(""), disp)) {
                    return (false, false);
                }
            }
            let rel;
            let (dir, item) = if *in_dir {
                let name = printf_basename(disp);
                let p = native;
                let parent = if name == "/" || name.trim_end_matches('/') == "." {
                    p
                } else {
                    p.parent().filter(|d| !d.as_os_str().is_empty()).unwrap_or_else(|| Path::new("."))
                };
                rel = if name == "/" { name.to_string() } else { format!("./{}", name) };
                (Some(parent), rel.as_str())
            } else {
                (None, disp)
            };
            if *plus {
                if let Some(b) = ctx.plus_batches.iter_mut().find(|(key, _, _, d)| key == id && d.as_deref() == dir) {
                    b.2.push(item.to_string());
                } else {
                    ctx.plus_batches.push((*id, cmd.clone(), vec![item.to_string()], dir.map(Path::to_path_buf)));
                }
                return (true, false);
            }
            if !ctx.flush_output() { return (false, false); }
            let argv: Vec<String> = cmd.iter().map(|c| c.replace("{}", item)).collect();
            (run_cmd_in(&argv, dir) == 0, false)
        }
    }
}

fn ftype_char_ft(ft: std::fs::FileType) -> char {
    if ft.is_symlink() {
        'l'
    } else if ft.is_dir() {
        'd'
    } else if ft.is_file() {
        'f'
    } else {
        #[cfg(unix)]
        {
            use std::os::unix::fs::FileTypeExt;
            if ft.is_block_device() { return 'b'; }
            if ft.is_char_device() { return 'c'; }
            if ft.is_socket() { return 's'; }
            if ft.is_fifo() { return 'p'; }
        }
        'U'
    }
}

fn ftype_char(m: &std::fs::Metadata) -> char {
    ftype_char_ft(m.file_type())
}

fn file_mode(native: &Path, m: &std::fs::Metadata) -> u32 {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let _ = native;
        m.mode() & 0o7777
    }
    #[cfg(not(unix))]
    {
        if m.is_symlink() { 0o777 } else { win_synth_mode(native, m) }
    }
}

fn symbolic_mode(mode: u32, m: &std::fs::Metadata) -> String {
    let mut out = String::with_capacity(10);
    out.push(if m.is_file() { '-' } else { ftype_char(m) });
    for (shift, special, set, unset) in [(6, 0o4000, 's', 'S'), (3, 0o2000, 's', 'S'), (0, 0o1000, 't', 'T')] {
        let bits = mode >> shift;
        out.push(if bits & 4 != 0 { 'r' } else { '-' });
        out.push(if bits & 2 != 0 { 'w' } else { '-' });
        out.push(match (mode & special != 0, bits & 1 != 0) {
            (true, true) => set, (true, false) => unset, (false, true) => 'x', _ => '-',
        });
    }
    out
}

#[cfg(not(unix))]
fn owner_field(_: &std::fs::Metadata, dir: char) -> String {
    if dir.is_ascii_uppercase() { "0".into() }
    else { std::env::var("USERNAME").unwrap_or_else(|_| "user".into()) }
}

#[cfg(unix)]
fn owner_field(m: &std::fs::Metadata, dir: char) -> String {
    use std::os::unix::fs::MetadataExt;
    let user = matches!(dir, 'u' | 'U');
    let id = if user { m.uid() } else { m.gid() };
    if dir.is_ascii_uppercase() { return id.to_string(); }
    account_name(user, id).unwrap_or_else(|| id.to_string())
}

// Use the system account databases (including /etc/passwd and /etc/group).
#[cfg(unix)]
fn account_id(user: bool, name: &str) -> Option<u32> {
    let name = std::ffi::CString::new(crate::shell::decode_raw_bytes(name).as_ref()).ok()?;
    let mut buf = vec![0; 16384];
    // The result points to our local struct and is read only on success.
    unsafe {
        if user {
            let mut pw = std::mem::zeroed();
            let mut result = std::ptr::null_mut();
            libc::getpwnam_r(name.as_ptr(), &mut pw, buf.as_mut_ptr(), buf.len(), &mut result);
            result.as_ref().map(|p| p.pw_uid)
        } else {
            let mut gr = std::mem::zeroed();
            let mut result = std::ptr::null_mut();
            libc::getgrnam_r(name.as_ptr(), &mut gr, buf.as_mut_ptr(), buf.len(), &mut result);
            result.as_ref().map(|g| g.gr_gid)
        }
    }
}

#[cfg(unix)]
fn account_name(user: bool, id: u32) -> Option<String> {
    // Reentrant lookups keep concurrent pipeline stages independent. The name
    // points into buf and is copied before that storage is released.
    let mut buf = vec![0; 16384];
    unsafe {
        let name = if user {
            let mut pw = std::mem::zeroed();
            let mut result = std::ptr::null_mut();
            libc::getpwuid_r(id, &mut pw, buf.as_mut_ptr(), buf.len(), &mut result);
            result.as_ref().map(|p| p.pw_name)
        } else {
            let mut gr = std::mem::zeroed();
            let mut result = std::ptr::null_mut();
            libc::getgrgid_r(id, &mut gr, buf.as_mut_ptr(), buf.len(), &mut result);
            result.as_ref().map(|g| g.gr_name)
        };
        name.filter(|p| !p.is_null()).map(|p| std::ffi::CStr::from_ptr(p).to_string_lossy().into_owned())
    }
}

fn list_entry(native: &Path, disp: &str, m: &std::fs::Metadata, ctx: &mut Ctx<'_>, file: Option<usize>) -> std::io::Result<()> {
    let (_, ino, links) = super::fs_ops::file_id_nlink(native, !m.is_symlink()).unwrap_or_default();
    let mode = symbolic_mode(file_mode(native, m), m);
    let (secs, nanos) = meta_time_epoch(native, m, true, 'm').unwrap_or_default();
    let (off, tz, _) = super::sys_ops::resolve_tz_at(ctx.tz.as_deref(), false, secs);
    let age = systime_to_epoch(ctx.now).0 - secs;
    let fmt = if (0..15_778_476).contains(&age) { "%b %e %H:%M" } else { "%b %e  %Y" };
    let stamp = super::sys_ops::format_date(fmt, secs, nanos, off, &tz);
    #[cfg(unix)]
    let (user, group) = (owner_field(m, 'u'), owner_field(m, 'g'));
    #[cfg(not(unix))]
    let (user, group) = ("user", "user");
    let out = ctx.output(file);
    write!(out, "{:9} {:6} {} {:3} {:8} {:8} {:8} {} ", ino, allocated_blocks(native, m).div_ceil(2), mode, links, user, group, m.len(), stamp)?;
    let mut filename = |s: &str, prefix: &[u8]| -> std::io::Result<()> {
        out.write_all(prefix)?;
        let bytes = crate::shell::decode_raw_bytes(s);
        for chunk in bytes.utf8_chunks() {
            for &b in chunk.valid().as_bytes() {
                match b {
                    b' ' | b'\\' => out.write_all(&[b'\\', b])?,
                    b'\n' => out.write_all(b"\\n")?,
                    b'\t' => out.write_all(b"\\t")?,
                    b if b.is_ascii_control() => write!(out, "\\{:03o}", b)?,
                    _ => out.write_all(&[b])?,
                }
            }
            for &b in chunk.invalid() {
                write!(out, "\\{:03o}", b)?;
            }
        }
        Ok(())
    };
    filename(disp, b"")?;
    if m.is_symlink() {
        if let Ok(target) = std::fs::read_link(native) {
            filename(&link_target(&target), b" -> ")?;
        }
    }
    writeln!(out)
}

struct FindFmtSpec {
    left: bool,
    zero: bool,
    plus: bool,
    alt: bool,
    space: bool,
    width: Option<usize>,
    prec: Option<usize>,
    dir: char,
    sub: Option<char>,
    known: bool,
    next_idx: usize,
}

fn parse_find_printf_spec(cs: &[char], pct_idx: usize) -> Result<FindFmtSpec, String> {
    let mut j = pct_idx + 1;
    let (mut left, mut zero, mut plus, mut space, mut alt) = (false, false, false, false, false);
    while j < cs.len() {
        match cs[j] {
            '-' => left = true,
            '0' => zero = true,
            '+' => plus = true,
            ' ' => space = true,
            '#' => alt = true,
            _ => break,
        }
        j += 1;
    }
    let mut width: Option<usize> = None;
    let ws = j;
    let mut wv = 0usize;
    while j < cs.len() && cs[j].is_ascii_digit() {
        wv = wv.saturating_mul(10).saturating_add((cs[j] as u8 - b'0') as usize);
        j += 1;
    }
    if j > ws {
        width = Some(wv.min(1_000_000));
    }
    let mut prec: Option<usize> = None;
    if j < cs.len() && cs[j] == '.' {
        j += 1;
        let mut pv = 0usize;
        while j < cs.len() && cs[j].is_ascii_digit() {
            pv = pv.saturating_mul(10).saturating_add((cs[j] as u8 - b'0') as usize);
            j += 1;
        }
        prec = Some(pv.min(1_000_000));
    }
    let Some(&dir) = cs.get(j) else {
        return Err("invalid -printf directive `%'".into());
    };
    j += 1;
    let sub = if matches!(dir, 'T' | 'A' | 'C') {
        let Some(&sub) = cs.get(j) else { return Err(format!("invalid -printf directive `%{}'", dir)); };
        j += 1;
        Some(sub)
    } else { None };
    let known = match sub {
        // On Linux strftime passes unknown conversions through literally.
        Some(c) => cfg!(target_os = "linux") || "%@+ABCDFGHIMPRSTUVWXYZabcdeghjklmnpqrstuwxyz".contains(c),
        None => "pfPHhsdyYmMnlkbugUGtaci%DFS".contains(dir),
    };
    Ok(FindFmtSpec { left, zero, plus, alt, space, width, prec, dir, sub, known, next_idx: j })
}

fn push_find_formatted(out: &mut Vec<u8>, raw: &str, num_kind: u8, sp: &FindFmtSpec) {
    // GNU truncates these metadata fields as strings. Keep zero-flag
    // padding for formats without precision, including standalone %010s.
    let string_precision = sp.prec.is_some() && matches!(sp.dir, 'n' | 'i' | 'b' | 'k' | 's');
    if num_kind > 0 && !string_precision {
        let signed = num_kind == 2;
        let (neg, mag) = match raw.strip_prefix('-') {
            Some(r) => (true, r),
            None => (false, raw),
        };
        let sign = if neg {
            "-"
        } else if signed && sp.plus {
            "+"
        } else if signed && sp.space {
            " "
        } else {
            ""
        };
        let digits = if sp.prec == Some(0) && mag == "0" { "" } else { mag };
        let zeros = sp.prec.unwrap_or(0).saturating_sub(digits.len());
        let pad = sp.width.unwrap_or(0).saturating_sub(sign.len() + zeros + digits.len());
        let zero_pad = sp.zero && sp.prec.is_none() && !sp.left;
        if !sp.left && !zero_pad { out.resize(out.len() + pad, b' '); }
        out.extend_from_slice(sign.as_bytes());
        out.resize(out.len() + if zero_pad { pad } else { zeros }, b'0');
        out.extend_from_slice(digits.as_bytes());
        if sp.left { out.resize(out.len() + pad, b' '); }
    } else {
        // GNU find uses printf's byte width and precision, even when the
        // last byte is in the middle of a UTF-8 code point.
        let raw = crate::shell::decode_raw_bytes(raw);
        let len = raw.len().min(sp.prec.unwrap_or(usize::MAX));
        let pad = sp.width.unwrap_or(0).saturating_sub(len);
        if !sp.left { out.resize(out.len() + pad, b' '); }
        out.extend_from_slice(&raw[..len]);
        if sp.left { out.resize(out.len() + pad, b' '); }
    }
}

// Decide %s padding once per format, before traversal. Legacy mixed
// fields use string widths. Git Bash also zero-pads repeated size fields.
fn validate_find_printf(fmt: &str) -> Result<bool, String> {
    let cs: Vec<char> = fmt.chars().collect();
    let (mut numeric_size, mut seen_size) = (true, false);
    let mut i = 0;
    while i < cs.len() {
        if cs[i] == '\\' && i + 1 < cs.len() {
            i += 2;
            continue;
        }
        if cs[i] == '%' {
            if i + 1 == cs.len() {
                return Err("error: % at end of format string".into());
            }
            let sp = parse_find_printf_spec(&cs, i)?;
            if !sp.known {
                // MSYS find reports a failed time conversion this way.
                if cfg!(windows) && sp.sub.is_some() { return Err("memory exhausted".into()); }
                let text: String = cs[i..sp.next_idx].iter().collect();
                return Err(format!("unsupported -printf directive `{}'", text));
            }
            if sp.dir != '%' {
                numeric_size &= sp.dir == 's' && (!seen_size || cfg!(windows));
                seen_size |= sp.dir == 's';
            }
            i = sp.next_idx;
            continue;
        }
        i += 1;
    }
    Ok(numeric_size)
}

fn find_printf(fmt: &str, numeric_size: bool, root: &str, disp: &str, native: &Path, depth: usize, info: &mut EntryMeta, ctx: &Ctx<'_>) -> Vec<u8> {
    let cs: Vec<char> = fmt.chars().collect();
    let mut o: Vec<u8> = Vec::with_capacity(fmt.len() + 32);
    let mut i = 0;
    while i < cs.len() {
        let c = cs[i];
        if c == '\\' && i + 1 < cs.len() {
            match cs[i + 1] {
                'a' => { o.push(0x07); i += 2; continue; }
                'b' => { o.push(0x08); i += 2; continue; }
                'c' => break,
                'f' => { o.push(0x0c); i += 2; continue; }
                'n' => { o.push(b'\n'); i += 2; continue; }
                'r' => { o.push(b'\r'); i += 2; continue; }
                't' => { o.push(b'\t'); i += 2; continue; }
                'v' => { o.push(0x0b); i += 2; continue; }
                '\\' => { o.push(b'\\'); i += 2; continue; }
                '0'..='7' => {
                    let mut v = 0u32;
                    let mut k = 0;
                    i += 1;
                    while k < 3 && i < cs.len() && cs[i].is_digit(8) {
                        v = v * 8 + cs[i].to_digit(8).unwrap();
                        i += 1;
                        k += 1;
                    }
                    o.push((v & 0xff) as u8);
                    continue;
                }
                _ => {
                    // The next character is literal even if it is '%'.
                    o.push(b'\\');
                    i += 1;
                }
            }
        }
        if c == '%' && i + 1 < cs.len() {
            if let Ok(sp) = parse_find_printf_spec(&cs, i) {
                if sp.dir == '%' {
                    // GNU find copies the opening percent and any flags/width verbatim.
                    o.extend(cs[i..sp.next_idx - 1].iter().map(|&c| c as u8));
                    i = sp.next_idx;
                    continue;
                }
                if !sp.known {
                    let text: String = cs[i..sp.next_idx].iter().collect();
                    o.extend_from_slice(&crate::shell::decode_raw_bytes(&text));
                    i = sp.next_idx;
                    continue;
                }
                let (val, num_kind): (String, u8) = match sp.dir {
                    'D' => {
                        let dev = super::fs_ops::file_id_nlink(native, ctx.follow_at(depth)).map_or(0, |id| id.0);
                        (dev.to_string(), 1)
                    }
                    'F' => (filesystem_type(native), 0),
                    'S' => {
                        let ratio = info.meta(native, depth, ctx).map_or(1.0, |m| {
                            if m.len() == 0 { 1.0 } else { allocated_blocks(native, m) as f64 * 512.0 / m.len() as f64 }
                        });
                        let digits = (5.0 - ratio.log10().floor()).clamp(0.0, 12.0) as usize;
                        let mut value = format!("{ratio:.digits$}");
                        if digits > 0 {
                            value.truncate(value.trim_end_matches('0').trim_end_matches('.').len());
                        }
                        (value, 0)
                    }
                    'p' => (disp.to_string(), 0),
                    'H' => (root.to_string(), 0),
                    'f' => (printf_basename(disp).to_string(), 0),
                    'P' => (
                        disp.strip_prefix(root)
                            .map(|s| s.trim_start_matches('/'))
                            .unwrap_or(disp)
                            .to_string(),
                        0,
                    ),
                    'h' => {
                        let trimmed = disp.trim_end_matches('/');
                        let h = match trimmed.rsplit_once('/') {
                            Some((dir, _)) => dir,
                            None if disp.ends_with('/') => trimmed,
                            None => ".",
                        };
                        (h.to_string(), 0)
                    }
                    's' => {
                        let len = info.meta(native, depth, ctx).map(|m| m.len()).unwrap_or(0);
                        (len.to_string(), u8::from(sp.zero && numeric_size))
                    }
                    'Y' => {
                        let ty = match std::fs::metadata(native) {
                            Ok(m) => ftype_char(&m),
                            Err(e) if e.kind() == std::io::ErrorKind::NotFound => 'N',
                            #[cfg(unix)]
                            Err(e) if e.raw_os_error() == Some(libc::ELOOP) => 'L',
                            #[cfg(windows)]
                            Err(e) if e.raw_os_error() == Some(windows_sys::Win32::Foundation::ERROR_CANT_RESOLVE_FILENAME as i32) => 'L',
                            Err(_) => '?',
                        };
                        (ty.to_string(), 0)
                    }
                    'm' | 'M' => {
                        let val = info.meta(native, depth, ctx).map(|m| {
                            let mode = file_mode(native, m);
                            if sp.dir == 'M' { symbolic_mode(mode, m) }
                            else if sp.alt && mode != 0 { format!("0{:o}", mode) }
                            else { format!("{:o}", mode) }
                        }).unwrap_or_default();
                        (val, u8::from(sp.dir == 'm'))
                    }
                    'n' | 'i' => {
                        let follow = info.file_type(native, depth, ctx).is_some_and(|ft| !ft.is_symlink());
                        let count = super::fs_ops::file_id_nlink(native, follow).map_or(0, |id| if sp.dir == 'i' { id.1 } else { id.2 });
                        (count.to_string(), 1)
                    }
                    'b' | 'k' => {
                        let blocks = info.meta(native, depth, ctx).map(|m| allocated_blocks(native, m)).unwrap_or(0);
                        (if sp.dir == 'k' { blocks.div_ceil(2) } else { blocks }.to_string(), 1)
                    }
                    'u' | 'g' | 'U' | 'G' => {
                        let value = info.meta(native, depth, ctx).map(|m| owner_field(m, sp.dir)).unwrap_or_default();
                        (value, u8::from(sp.dir.is_ascii_uppercase()))
                    }
                    'l' => {
                        let s = info.file_type(native, depth, ctx).filter(|ft| ft.is_symlink())
                            .and_then(|_| std::fs::read_link(native).ok())
                            .map(|t| link_target(&t))
                            .unwrap_or_default();
                        (s, 0)
                    }
                    'd' => (depth.to_string(), 2),
                    'y' => (info.file_type(native, depth, ctx).map(ftype_char_ft).unwrap_or('U').to_string(), 0),
                    'T' | 't' | 'A' | 'a' | 'C' | 'c' => {
                        let kind = sp.dir.to_ascii_lowercase();
                        let (secs, ns) = info.meta(native, depth, ctx).ok().and_then(|m| meta_time_epoch(native, m, ctx.follow_at(depth), kind)).unwrap_or_default();
                        let sub = sp.sub.unwrap_or('c');
                        if sub == '@' {
                            // SystemTime is normalized to floor(seconds) and positive nanos.
                            let stamp = if secs < 0 && ns != 0 {
                                format!("-{}.{:09}0", -(secs + 1), 1_000_000_000 - ns)
                            } else {
                                format!("{}.{:09}0", secs, ns)
                            };
                            (stamp, 0)
                        } else {
                            let (off, tz_name, _) = super::sys_ops::resolve_tz_at(ctx.tz.as_deref(), false, secs);
                            let fmt = match sub {
                                '+' => format!("%F+%T.{:09}0", ns),
                                'S' | 'T' | 'X' => format!("%{}.{:09}0", sub, ns),
                                'c' if sp.sub.is_none() => format!("%a %b %e %T.{:09}0 %Y", ns),
                                _ => format!("%{}", sub),
                            };
                            (super::sys_ops::format_date(&fmt, secs, ns, off, &tz_name), 0)
                        }
                    }
                    x => (format!("%{}", x), 0),
                };
                push_find_formatted(&mut o, &val, num_kind, &sp);
                i = sp.next_idx;
                continue;
            }
        }
        // Decode a complete literal run so escaped PUA pairs stay together.
        if cs[i].is_ascii() {
            o.push(cs[i] as u8);
            i += 1;
        } else {
            let start = i;
            i += 1;
            while i < cs.len() && !cs[i].is_ascii() { i += 1; }
            let literal: String = cs[start..i].iter().collect();
            o.extend_from_slice(&crate::shell::decode_raw_bytes(&literal));
        }
    }
    o
}

fn try_run_cmd_inproc(argv: &[String], dir: Option<&Path>) -> Option<i32> {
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
            let r = crate::builtins::echo_direct(&argv[1..], &crate::shell::Io::from_std());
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
    let cwd = dir.map(|d| d.to_path_buf()).unwrap_or_else(|| std::env::current_dir().unwrap_or_default());
    let tz = crate::applets::env_applet_ctx(crate::applets::xargs::context_name(argv));
    let io = crate::shell::Io::from_std();
    let res = crate::fast::try_run_stateless(argv, &cwd, tz.as_deref(), &io);
    if res.is_some() {
        crate::shell::flush_out();
    }
    res
}

/// Run a command through a fresh flash-sh (or in-process for simple builtins/stateless applets)
/// so applets and PATH are resolved the same way.
fn run_cmd_in(argv: &[String], dir: Option<&Path>) -> i32 {
    if let Some(code) = try_run_cmd_inproc(argv, dir) {
        return code;
    }
    let exe = match std::env::current_exe() {
        Ok(e) => e,
        Err(e) => {
            eprintln!("{}: {}", argv.first().map_or("xargs", String::as_str), crate::shell::io_err_text(&e));
            return 127;
        }
    };
    let mut c = crate::proc::inherited_command(exe);
    c.arg("-c").arg("\"$@\"").arg("flash-sh");
    crate::umask::apply_to_command(&mut c);
    for a in argv {
        c.arg(a);
    }
    if let Some(d) = dir {
        c.current_dir(d);
    }
    if !crate::shell::INHERITED_ENCODED.load(std::sync::atomic::Ordering::Relaxed) {
        c.env_clear();
        for (k, v) in std::env::vars_os() {
            c.env(k, crate::shell::encode_os_str(&v, false));
        }
    }
    c.env_remove("FLASH_SH_APPLET");
    c.env("FLASH_SH_ENCODED", "1");
    match crate::proc::status(&mut c) {
        Ok(s) => crate::proc::status_code(s),
        Err(e) => {
            eprintln!("{}: {}", argv.first().map_or("xargs", String::as_str), crate::shell::io_err_text(&e));
            if e.kind() == std::io::ErrorKind::NotFound { 127 } else { 126 }
        }
    }
}
