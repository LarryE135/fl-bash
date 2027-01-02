//! POSIX-style paths (`/c/Users/x`, `~`, `/tmp`, `/dev/null`) <-> native Windows paths (`C:\Users\x`).
//! On Linux everything is the identity. The `*_w` variants take an explicit `win` flag so the
//! Windows rules can be unit-tested on any OS.
use std::borrow::Cow;
use std::path::{Path, PathBuf};

pub const IS_WIN: bool = cfg!(windows);
pub const WIN_NULL_TARGET: &str = r"\\?\NUL";

#[cfg(windows)]
pub fn is_null_link(p: &Path) -> bool {
    std::fs::read_link(p).is_ok_and(|t| t.as_os_str().eq_ignore_ascii_case(WIN_NULL_TARGET))
}

#[cfg(windows)]
pub fn rejected_null_link(p: &Path, e: &std::io::Error) -> bool {
    use windows_sys::Win32::Foundation::ERROR_INVALID_REPARSE_DATA;
    e.raw_os_error() == Some(ERROR_INVALID_REPARSE_DATA as i32) && is_null_link(p)
}

/// Some Windows versions store the absolute NUL symlink but reject it when
/// following it. Retry only that specific failure, preserving the open mode.
/// Keep this out of resolve() so unlink and rename still act on the link.
pub fn open_stream(p: &Path, options: &std::fs::OpenOptions) -> std::io::Result<std::fs::File> {
    let result = options.open(p);
    #[cfg(windows)]
    if matches!(&result, Err(e) if rejected_null_link(p, e)) {
        return options.open(WIN_NULL_TARGET);
    }
    result
}

pub fn open_read(p: &Path) -> std::io::Result<std::fs::File> {
    open_stream(p, std::fs::OpenOptions::new().read(true))
}

#[cfg(windows)]
use windows_sys::Win32::Globalization::{
    GetACP, GetOEMCP, MultiByteToWideChar, CP_UTF8, MB_ERR_INVALID_CHARS,
};
#[cfg(windows)]
use windows_sys::Win32::System::Console::GetConsoleOutputCP;

/// Filter and deduplicate candidate Windows codepages, skipping 0 (invalid/no console) and 65001 (UTF-8).
#[cfg(windows)]
fn collect_codepages(raw: [u32; 3]) -> ([u32; 3], usize) {
    let mut out = [0u32; 3];
    let mut len = 0usize;
    for cp in raw {
        if cp != 0 && cp != CP_UTF8 && !out[..len].contains(&cp) {
            out[len] = cp;
            len += 1;
        }
    }
    (out, len)
}

/// Active non-UTF-8 Windows system codepages in priority order:
/// active console output codepage (e.g. `chcp` / `cmd.exe`), OEM codepage, then ANSI codepage.
#[cfg(windows)]
fn system_codepages() -> ([u32; 3], usize) {
    // SAFETY: parameterless kernel32 getters with no preconditions.
    let (con, oem, acp) = unsafe { (GetConsoleOutputCP(), GetOEMCP(), GetACP()) };
    collect_codepages([con, oem, acp])
}

/// Strictly decode `bytes` under Windows codepage `cp` using `MB_ERR_INVALID_CHARS`.
/// Rejects codepage 0, UTF-8 (65001), embedded NUL bytes, and any invalid byte sequence
/// without substituting U+FFFD.
#[cfg(windows)]
fn decode_bytes_with_codepage(cp: u32, bytes: &[u8]) -> Option<String> {
    if cp == 0 || cp == CP_UTF8 || bytes.contains(&0) {
        return None;
    }
    if bytes.is_empty() {
        return Some(String::new());
    }
    let len = i32::try_from(bytes.len()).ok()?;
    // SAFETY: `bytes.as_ptr()` is valid for `len` bytes; null output with 0 length queries size.
    let needed = unsafe {
        MultiByteToWideChar(cp, MB_ERR_INVALID_CHARS, bytes.as_ptr(), len, std::ptr::null_mut(), 0)
    };
    if needed <= 0 {
        return None;
    }
    let mut wide = vec![0u16; needed as usize];
    // SAFETY: `bytes` and `wide` have exact valid lengths `len` and `needed`.
    let written = unsafe {
        MultiByteToWideChar(cp, MB_ERR_INVALID_CHARS, bytes.as_ptr(), len, wide.as_mut_ptr(), needed)
    };
    if written <= 0 || written > needed {
        return None;
    }
    wide.truncate(written as usize);
    if wide.contains(&0) {
        return None;
    }
    String::from_utf16(&wide).ok()
}

/// Decode a tunneled path string under Windows codepage `cp`.
/// Splits only on `/` (`0x2F`, which is never a lead or trail byte in any Windows DBCS codepage)
/// so UTF-8 directory prefixes like `/tmp/测试/<cp936-file>` stay intact while preserving `\`
/// (`0x5C`, which can be a DBCS trail byte such as GBK `0x81 0x5C`).
/// Fails atomically (`None`) if any raw-byte segment is invalid under `cp` or contains NUL.
#[cfg(windows)]
fn decode_segments_with_codepage(cp: u32, s: &str) -> Option<String> {
    if s.as_bytes().contains(&0) {
        return None;
    }
    if !s.contains('/') {
        let raw = crate::shell::decode_raw_bytes(s);
        return decode_bytes_with_codepage(cp, &raw);
    }
    let mut out = String::with_capacity(s.len());
    for (i, seg) in s.split('/').enumerate() {
        if i > 0 {
            out.push('/');
        }
        if !crate::shell::has_raw_tunnel(seg) {
            out.push_str(seg);
        } else if !crate::shell::has_raw_bytes(seg) {
            let raw = crate::shell::decode_raw_bytes(seg);
            out.push_str(std::str::from_utf8(&raw).ok()?);
        } else {
            let raw = crate::shell::decode_raw_bytes(seg);
            out.push_str(&decode_bytes_with_codepage(cp, &raw)?);
        }
    }
    Some(out)
}

/// Decode raw-byte tunnel sentinels at the filesystem boundary:
/// - Fast path: strings without any tunnel sentinel are returned untouched (valid UTF-8 is never reinterpreted).
/// - Escaped literal PUA-B (`!has_raw_bytes`): unescaped back to exact UTF-8.
/// - Unescaped raw bytes (`has_raw_bytes`) on Windows: strictly decoded using active system codepages;
///   if all codepages reject the bytes, returns `s` unchanged so lookups fail cleanly without U+FFFD.
fn decode_native_path(s: &str) -> Cow<'_, str> {
    if !crate::shell::has_raw_tunnel(s) {
        return Cow::Borrowed(s);
    }
    if !crate::shell::has_raw_bytes(s) {
        let raw = crate::shell::decode_raw_bytes(s);
        return match std::str::from_utf8(&raw) {
            Ok(u) => Cow::Owned(u.to_owned()),
            Err(_) => Cow::Borrowed(s),
        };
    }
    #[cfg(windows)]
    {
        let (cps, n_cps) = system_codepages();
        for &cp in &cps[..n_cps] {
            if let Some(dec) = decode_segments_with_codepage(cp, s) {
                return Cow::Owned(dec);
            }
        }
    }
    Cow::Borrowed(s)
}

// Shell exports are scoped to one command and its worker threads. Mutating
// the process environment here would leak into other shells and requests.
#[cfg(windows)]
thread_local! {
    static TEMP_ROOT: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) };
}

#[cfg(windows)]
pub struct TempScope(Option<PathBuf>);

#[cfg(windows)]
pub const TEMP_VARS: [&str; 3] = ["TMPDIR", "TEMP", "TMP"];

// An inherited TMPDIR is a fallback after all explicit shell assignments.
#[cfg(windows)]
pub const INHERITED_TMPDIR_BIT: u8 = 1 << TEMP_VARS.len();
#[cfg(windows)]
pub const LOCAL_TEMP_BIT: u8 = INHERITED_TMPDIR_BIT << 1;
#[cfg(windows)]
pub const MIXED_TEMP_BIT: u8 = LOCAL_TEMP_BIT << 1;
#[cfg(windows)]
pub const UNSET_TEMP_BIT: u8 = MIXED_TEMP_BIT << 1;

#[cfg(windows)]
impl Drop for TempScope {
    fn drop(&mut self) {
        TEMP_ROOT.set(self.0.take());
    }
}

#[cfg(windows)]
pub fn temp_override() -> Option<PathBuf> {
    TEMP_ROOT.with_borrow(Clone::clone)
}

#[cfg(windows)]
pub fn bind_temp(root: Option<PathBuf>) -> TempScope {
    TempScope(TEMP_ROOT.replace(root))
}

#[cfg(windows)]
pub fn shell_temp_value(sh: &crate::shell::Shell, temps: &[(String, String)]) -> Option<String> {
    let changed = sh.rare.as_ref().map_or(0, |r| r.temp_changed);
    if changed == 0 && temps.is_empty() { return None; }

    // Resolve explicit shell writes even for unexported variables. Mixed-case
    // aliases use the same write order as the native child environment.
    let temp_value = |key: &str| {
        let mut binding = sh.lookup_raw(key);
        if changed & MIXED_TEMP_BIT != 0 {
            binding = sh.globals.keys().chain(sh.locals.iter().rev().flatten().flat_map(|f| f.keys()))
                .filter(|n| n.eq_ignore_ascii_case(key))
                .filter_map(|n| sh.lookup_raw(n).filter(|v| !v.unset).map(|v| (n, v)))
                .max_by_key(|(n, v)| (v.export_order, *n))
                .map(|(_, v)| v);
        }
        binding.and_then(|v| v.scalar()).filter(|s| !s.is_empty())
    };
    for (i, key) in TEMP_VARS.iter().enumerate() {
        if let Some((_, value)) = temps.iter().rev().find(|(k, _)| k.eq_ignore_ascii_case(key)) {
            if !value.is_empty() { return Some(value.clone()); }
            continue;
        }
        let local = changed & LOCAL_TEMP_BIT != 0 && sh.locals.iter().rev().flatten()
            .any(|f| f.keys().any(|k| k.eq_ignore_ascii_case(key)));
        if local || changed & (1 << i) != 0 {
            if let Some(value) = temp_value(key) { return Some(value); }
        }
    }
    if changed & INHERITED_TMPDIR_BIT != 0 {
        if let Some(value) = temp_value("TMPDIR") { return Some(value); }
    }
    // Empty command prefixes retain the process default. An explicit unset
    // instead changes the native fallback chain, without mutating std::env.
    if changed & UNSET_TEMP_BIT != 0 {
        return ["TMP", "TEMP", "USERPROFILE", "SYSTEMROOT"].into_iter()
            .find_map(|key| sh.get_exported(key, &[]).filter(|s| !s.is_empty()));
    }
    None
}

#[cfg(windows)]
pub fn shell_temp(sh: &crate::shell::Shell, temps: &[(String, String)]) -> Option<TempScope> {
    if temps.is_empty() && sh.rare.as_ref().is_none_or(|r| r.temp_changed == 0) { return None; }
    let root = shell_temp_value(sh, temps);
    // Resolve TMPDIR=/tmp/sub against the process root exactly once.
    let scope = bind_temp(None);
    TEMP_ROOT.set(root.map(|v| resolve(&sh.cwd, &v)));
    Some(scope)
}

/// `/c/foo/bar` -> `C:\foo\bar`; `/tmp/x` -> `%TEMP%\x`; `/dev/null` -> `NUL`. Other strings unchanged.
/// Tests can supply a fixed temp root. Only /tmp needs a system query, and a
/// standby request can replace the environment before its first conversion.
fn posix_to_native_w(s: &str, win: bool, tmp: Option<&str>) -> String {
    if !win {
        return s.to_string();
    }
    if s == "/dev/null" {
        return "NUL".into();
    }
    let b = s.as_bytes();
    if b.len() >= 2 && b[0] == b'/' && b[1].is_ascii_alphabetic() && (b.len() == 2 || b[2] == b'/') {
        let drive = (b[1] as char).to_ascii_uppercase();
        let rest = if b.len() > 2 { &s[3..] } else { "" };
        return format!("{}:\\{}", drive, rest.replace('/', "\\"));
    }
    if s == "/tmp" || s.starts_with("/tmp/") {
        let (temp, dir);
        let tmp = match tmp {
            Some(t) => t,
            None => {
                #[cfg(windows)]
                let root = temp_override();
                #[cfg(not(windows))]
                let root = None;
                temp = root.unwrap_or_else(std::env::temp_dir);
                dir = temp.to_string_lossy();
                if s == "/tmp" && temp.parent().is_none() {
                    return dir.into_owned();
                }
                dir.trim_end_matches(['\\', '/'])
            }
        };
        return format!("{}{}", tmp, s[4..].replace('/', "\\"));
    }
    s.to_string()
}

/// `C:\Users\x` -> `/c/Users/x` (Windows); identity elsewhere.
pub fn native_to_posix_w(s: &str, win: bool) -> String {
    if !win {
        return s.to_string();
    }
    if let Some(share) = s.strip_prefix(r"\\?\UNC\") {
        return format!("//{}", share.replace('\\', "/"));
    }
    let s = s.strip_prefix(r"\\?\").unwrap_or(s);
    let b = s.as_bytes();
    if b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && matches!(b[2], b'/' | b'\\') {
        let drive = (b[0] as char).to_ascii_lowercase();
        let rest = s[2..].replace('\\', "/");
        return format!("/{}{}", drive, rest.trim_end_matches('/'));
    }
    s.replace('\\', "/")
}

pub fn to_native(s: &str) -> String {
    let decoded = decode_native_path(s);
    posix_to_native_w(&decoded, IS_WIN, None)
}

/// Prepare a path for splitting into components. Windows must decode DBCS
/// before looking for separators. Unix keeps the reversible encoding (even
/// for literal PUA characters) until a component becomes an OS string.
pub fn decode_path(s: &str) -> Cow<'_, str> {
    #[cfg(unix)]
    { Cow::Borrowed(s) }
    #[cfg(windows)]
    { decode_native_path(s) }
}

/// Resolve a slice returned by `decode_path`, decoding exactly once.
pub fn resolve_decoded(cwd: &Path, decoded: &str) -> PathBuf {
    #[cfg(unix)]
    { resolve(cwd, decoded) }
    #[cfg(windows)]
    { resolve_native(cwd, &posix_to_native_w(decoded, true, None)) }
}

/// Decode a shell-tunneled path string to raw bytes and normalize Windows `\` path separators
/// to `/` without splitting Windows DBCS trail byte `0x5C` (such as GBK `0x81 0x5C` = `乗`).
pub fn raw_path_with_slashes(s: &str) -> Vec<u8> {
    let raw = crate::shell::decode_raw_bytes(s);
    if !IS_WIN {
        return raw.into_owned();
    }
    if !crate::shell::has_raw_bytes(s) {
        let mut v = raw.into_owned();
        for b in &mut v {
            if *b == b'\\' {
                *b = b'/';
            }
        }
        return v;
    }
    #[cfg(windows)]
    {
        let (cps, n_cps) = system_codepages();
        let cps = &cps[..n_cps];
        let mut out = Vec::with_capacity(raw.len());
        let mut i = 0;
        while i < raw.len() {
            if raw[i] >= 0x80
                && i + 1 < raw.len()
                && cps.iter().any(|&cp| {
                    decode_bytes_with_codepage(cp, &raw[i..i + 2])
                        .is_some_and(|u| u.chars().count() == 1)
                })
            {
                out.push(raw[i]);
                out.push(raw[i + 1]);
                i += 2;
            } else if raw[i] == b'\\' {
                out.push(b'/');
                i += 1;
            } else {
                out.push(raw[i]);
                i += 1;
            }
        }
        out
    }
    #[cfg(not(windows))]
    {
        raw.into_owned()
    }
}

/// Join a shell-tunneled relative filename/subpath onto an already-resolved directory `dir`,
/// decoding CP936 bytes (with multi-codepage existence probing on Windows) and unescaping PUA-B.
pub fn join_raw(dir: &Path, rel: &str) -> PathBuf {
    if !crate::shell::has_raw_tunnel(rel) {
        return dir.join(rel);
    }
    if !crate::shell::has_raw_bytes(rel) {
        let raw = crate::shell::decode_raw_bytes(rel);
        return match std::str::from_utf8(&raw) {
            Ok(u) => dir.join(u),
            Err(_) => dir.join(rel),
        };
    }
    #[cfg(windows)]
    {
        let (cps, n_cps) = system_codepages();
        let cps = &cps[..n_cps];
        let mut first_valid: Option<PathBuf> = None;
        for &cp in cps {
            if let Some(dec) = decode_segments_with_codepage(cp, rel) {
                let cand = dir.join(&dec);
                if cps.len() <= 1 || std::fs::symlink_metadata(&cand).is_ok() {
                    return cand;
                }
                if first_valid.is_none() {
                    first_valid = Some(cand);
                }
            }
        }
        if let Some(p) = first_valid {
            return p;
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        dir.join(std::ffi::OsStr::from_bytes(&crate::shell::decode_raw_bytes(rel)))
    }
    #[cfg(windows)]
    { dir.join(rel) }
}

pub fn disk_name(name: &std::ffi::OsStr) -> Cow<'_, str> {
    #[cfg(unix)]
    { Cow::Owned(crate::shell::encode_os_str(name, false)) }
    #[cfg(windows)]
    { name.to_string_lossy() }
}

pub fn to_posix(p: &Path) -> String {
    #[cfg(unix)]
    { crate::shell::encode_os_str(p.as_os_str(), false) }
    #[cfg(windows)]
    { native_to_posix_w(&p.to_string_lossy(), true) }
}

// A verbatim name ending in a space or dot can alias an unrelated file
// once its prefix is stripped. Keep the prefix through all filesystem I/O.
pub fn canonicalize_clean(p: &Path) -> std::io::Result<PathBuf> {
    let c = std::fs::canonicalize(p)?;
    #[cfg(windows)]
    if !has_win_trailing_space_or_dot(&c) {
        if let Some(s) = c.to_str().and_then(|s| s.strip_prefix(r"\\?\")) {
            if matches!(s.as_bytes().get(1), Some(b':')) {
                return Ok(PathBuf::from(s));
            }
        }
    }
    Ok(c)
}

#[cfg(windows)]
fn has_win_trailing_space_or_dot(p: &Path) -> bool {
    p.components().any(|c| match c {
        std::path::Component::Normal(s) => matches!(s.as_encoded_bytes().last(), Some(b' ' | b'.')),
        _ => false,
    })
}

/// On Windows, normal Win32 APIs silently strip trailing spaces and dots from path components
/// (so `rm 'a '` or `rm a.` would delete `a`, and `rm -rf d.` would delete `d`).
/// When any normal component ends with `' '` or `'.'` (excluding `.` and `..`), switch to an
/// exact `\\?\` verbatim path after lexically normalizing `.` / `..` so NTFS addresses the exact name.
#[cfg(windows)]
pub fn win_verbatim_if_trailing(p: PathBuf) -> PathBuf {
    if !has_win_trailing_space_or_dot(&p) {
        return p;
    }
    win_verbatim(p)
}

#[cfg(windows)]
pub(crate) fn win_verbatim(p: PathBuf) -> PathBuf {
    use std::ffi::OsString;
    use std::path::{Component, Prefix};
    let norm = normalize(&p);
    let mut comps = norm.components();
    let Some(Component::Prefix(pr)) = comps.next() else {
        return p;
    };
    let mut out = OsString::new();
    match pr.kind() {
        Prefix::Verbatim(_) | Prefix::VerbatimDisk(_) | Prefix::VerbatimUNC(_, _) | Prefix::DeviceNS(_) => {
            return norm;
        }
        Prefix::Disk(d) => {
            if !matches!(comps.next(), Some(Component::RootDir)) {
                return p;
            }
            out.push(r"\\?\");
            out.push(format!("{}:\\", d as char));
        }
        Prefix::UNC(server, share) => {
            let _ = matches!(comps.next(), Some(Component::RootDir));
            out.push(r"\\?\UNC\");
            out.push(server);
            out.push(r"\");
            out.push(share);
        }
    }
    let mut first = true;
    for c in comps {
        if let Component::Normal(seg) = c {
            if !first || !out.to_string_lossy().ends_with('\\') {
                out.push(r"\");
            }
            out.push(seg);
            first = false;
        }
    }
    PathBuf::from(out)
}

#[cfg(not(windows))]
#[inline]
pub fn win_verbatim_if_trailing(p: PathBuf) -> PathBuf {
    p
}

// Win32 collapses ".." and a final "." before it asks the filesystem. For
// file I/O each prefix must be a directory, and junctions must be followed
// before stepping up. Do no extra I/O for ordinary names.
#[cfg(windows)]
#[inline(never)]
fn resolve_win_dots(cwd: &Path, n: &str, final_dot: bool) -> Option<PathBuf> {
    use std::path::Component;
    let path = Path::new(n);
    let mut cur = cwd.to_path_buf();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                cur = win_verbatim_if_trailing(cur);
                if !cur.is_dir() {
                    return None;
                }
                cur = std::fs::canonicalize(cur).ok()?;
                cur.pop();
            }
            _ => cur.push(part.as_os_str()),
        }
    }
    let mut out = win_verbatim_if_trailing(cur);
    if final_dot {
        if !out.is_dir() {
            return None;
        }
        if out.is_symlink() {
            out = std::fs::canonicalize(out).ok()?;
        }
    }
    if n.ends_with(['/', '\\']) {
        out.push("");
    }
    Some(out)
}

#[cfg(windows)]
const INVALID_PREFIX: &str = "\0";

pub fn invalid_prefix(p: &Path) -> bool {
    #[cfg(windows)]
    { p.as_os_str() == INVALID_PREFIX }
    #[cfg(not(windows))]
    { let _ = p; false }
}

// Path::join replaces its base for a drive-relative operand ("C:file").
// Only the shell's current drive has a known working directory. Never use
// the host process's stale per-drive directory for another drive.
pub fn drive_relative(s: &str) -> bool {
    let b = s.as_bytes();
    IS_WIN && b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':'
        && !matches!(b.get(2), Some(b'/' | b'\\'))
}

fn resolve_native(cwd: &Path, n: &str) -> PathBuf {
    resolve_native_inner(cwd, n, false)
}

fn resolve_native_inner(cwd: &Path, n: &str, lexical: bool) -> PathBuf {
    #[cfg(windows)]
    let n = if drive_relative(n) {
        use std::path::{Component, Prefix};
        let drive = match cwd.components().next() {
            Some(Component::Prefix(p)) => match p.kind() {
                Prefix::Disk(d) | Prefix::VerbatimDisk(d) => Some(d),
                _ => None,
            },
            _ => None,
        };
        let same_drive = drive == Some(n.as_bytes()[0].to_ascii_uppercase());
        if n.len() == 2 && !same_drive {
            return PathBuf::from(format!("{}\\", n));
        }
        if !cwd.is_absolute() || !same_drive
            || matches!(Path::new(&n[2..]).components().next(), Some(Component::Prefix(_))) {
            return PathBuf::from(INVALID_PREFIX);
        }
        if n.len() == 2 { return cwd.to_owned(); }
        &n[2..]
    } else { n };
    #[cfg(not(windows))]
    let _ = lexical;
    #[cfg(windows)]
    if !lexical && n.as_bytes().contains(&b'.') {
        let trimmed = n.trim_end_matches(['/', '\\']);
        let final_dot = trimmed.ends_with("/.") || trimmed.ends_with(r"\.");
        if final_dot || (n.contains("..") && n.split(['/', '\\']).any(|c| c == "..")) {
            // Preserve failure even if a caller appends a child name. An empty
            // PathBuf would make that child relative to the process directory.
            return resolve_win_dots(cwd, n, final_dot).unwrap_or_else(|| PathBuf::from(INVALID_PREFIX));
        }
    }
    join_native(cwd, n)
}

fn join_native(cwd: &Path, n: &str) -> PathBuf {
    // POSIX 4.13: an empty pathname shall never resolve to `cwd`; return an empty PathBuf
    // so filesystem syscalls consistently fail with ENOENT (`No such file or directory`).
    if n.is_empty() {
        return PathBuf::new();
    }
    let p = Path::new(n);
    #[cfg(windows)]
    if n.eq_ignore_ascii_case("NUL") || n.eq_ignore_ascii_case("./NUL") || n.eq_ignore_ascii_case(r".\NUL") {
        return PathBuf::from("NUL");
    }
    let out = if p.is_absolute() {
        p.to_path_buf()
    } else if IS_WIN && (n.starts_with('/') || n.starts_with('\\')) {
        // rooted but no drive: use the cwd's drive prefix if present
        let prefix = match cwd.components().next() {
            Some(std::path::Component::Prefix(p)) => p.as_os_str().to_string_lossy().to_string(),
            _ => String::new(),
        };
        PathBuf::from(format!("{}{}", prefix, n))
    } else {
        cwd.join(p)
    };
    win_verbatim_if_trailing(out)
}

#[cfg(windows)]
fn resolve_win_raw(cwd: &Path, s: &str) -> PathBuf {
    let (cps, n_cps) = system_codepages();
    let cps = &cps[..n_cps];
    let has_mixed_non_ascii_seg = s.contains('/')
        && s.split('/').any(|seg| !seg.is_ascii() && !crate::shell::has_raw_bytes(seg));
    let need_probe = cps.len() > 1 || has_mixed_non_ascii_seg;
    let mut first_valid: Option<PathBuf> = None;
    for &cp in cps {
        if let Some(dec) = decode_segments_with_codepage(cp, s) {
            let nat = posix_to_native_w(&dec, true, None);
            let cand = resolve_native(cwd, &nat);
            if !need_probe {
                return cand;
            }
            if std::fs::symlink_metadata(&cand).is_ok() {
                return cand;
            }
            if first_valid.is_none() {
                first_valid = Some(cand);
            }
        }
        if has_mixed_non_ascii_seg {
            let raw = crate::shell::decode_raw_bytes(s);
            if let Some(dec) = decode_bytes_with_codepage(cp, &raw) {
                let nat = posix_to_native_w(&dec, true, None);
                let cand = resolve_native(cwd, &nat);
                if std::fs::symlink_metadata(&cand).is_ok() {
                    return cand;
                }
                if first_valid.is_none() {
                    first_valid = Some(cand);
                }
            }
        }
    }
    first_valid.unwrap_or_else(|| {
        let n = posix_to_native_w(s, true, None);
        resolve_native(cwd, &n)
    })
}

/// Resolve a user-supplied path against the shell's current directory.
pub fn resolve(cwd: &Path, s: &str) -> PathBuf {
    if !crate::shell::has_raw_tunnel(s) {
        let n = posix_to_native_w(s, IS_WIN, None);
        return resolve_native(cwd, &n);
    }
    #[cfg(unix)]
    { join_raw(cwd, s) }
    #[cfg(windows)]
    {
        if crate::shell::has_raw_bytes(s) {
            return resolve_win_raw(cwd, s);
        }
        resolve_native(cwd, &to_native(s))
    }
}

/// Logical cd and realpath interpret "." and ".." themselves.
pub fn resolve_lexical(cwd: &Path, s: &str) -> PathBuf {
    if IS_WIN && s.contains('.') {
        return resolve_native_inner(cwd, &to_native(s), true);
    }
    resolve(cwd, s)
}

fn looks_posix_path(s: &str) -> bool {
    let b = s.as_bytes();
    (b.len() >= 3 && b[0] == b'/' && b[1].is_ascii_alphabetic() && b[2] == b'/')
        || s == "/dev/null"
        || s == "/tmp"
        || s.starts_with("/tmp/")
}

fn convert_path_list_w(s: &str, win: bool, tmp: Option<&str>) -> Option<String> {
    // Native drives and mixed mount specifications must stay literal.
    // Two POSIX roots establish a list even if its last item is relative.
    if !win || !s.contains(':') || s.contains(';') {
        return None;
    }
    let mut out = String::new();
    let mut count = 0usize;
    let mut parts = s.split(':').peekable();
    while let Some(seg) = parts.next() {
        let drive_root = matches!(seg.as_bytes(), [b'/', d] if d.is_ascii_alphabetic());
        if !drive_root && !looks_posix_path(seg) {
            if count < 2 || parts.peek().is_some() || seg.starts_with(['/', '\\']) {
                return None;
            }
            out.push(';');
            out.push_str(&seg.replace('/', "\\"));
            return Some(out);
        }
        if count > 0 {
            out.push(';');
        }
        out.push_str(&posix_to_native_w(seg, win, tmp));
        count += 1;
    }
    (count >= 2).then_some(out)
}

/// True when MSYS-style path conversion is disabled by `MSYS_NO_PATHCONV` or `MSYS2_ARG_CONV_EXCL`.
pub fn arg_conv_excluded(arg: &str, no_pathconv: bool, excl: Option<&str>) -> bool {
    if no_pathconv {
        return true;
    }
    if let Some(ex) = excl {
        for pat in ex.split(';') {
            if pat.is_empty() {
                continue;
            }
            if pat == "*" || arg.starts_with(pat) {
                return true;
            }
        }
    }
    false
}

/// True when an env value for `MSYS_NO_PATHCONV` disables POSIX-to-Windows conversion.
pub fn is_no_pathconv(val: Option<&str>) -> bool {
    val.is_some()
}

/// Recognize the path portion only at a known argument boundary. In
/// particular, leave URLs, standalone /X switches and mixed mount lists alone.
fn convert_arg_w(a: &str, win: bool, tmp: Option<&str>) -> String {
    if !win {
        return a.to_string();
    }
    if a.len() > 2 && a.starts_with("//") && !a.trim_start_matches('/').contains('/') && !a.ends_with('/') {
        return a[1..].to_string();
    }
    let start = match a.as_bytes() {
        [b'@' | b'+', b'/', ..] => 1,
        [b'-', opt, b'/', ..] if opt.is_ascii_alphabetic() => 2,
        _ => a.split_once('=').filter(|(k, _)| {
            crate::parser::is_name(k) || (k.starts_with('-') && !k.contains(['/', ':']))
        }).map_or(0, |(k, _)| k.len() + 1),
    };
    let (prefix, value) = a.split_at(start);
    if let Some(list) = convert_path_list_w(value, win, tmp) {
        return format!("{prefix}{list}");
    }
    if !value.contains(':') && looks_posix_path(value) {
        return format!("{prefix}{}", posix_to_native_w(value, win, tmp));
    }
    a.to_string()
}

pub fn convert_arg_with_env(a: &str, no_pathconv: bool, excl: Option<&str>) -> String {
    if !IS_WIN || arg_conv_excluded(a, no_pathconv, excl) {
        return a.to_string();
    }
    convert_arg_w(a, true, None)
}

pub fn env_conv_excluded(key: &str, excl: Option<&str>) -> bool {
    excl.is_some_and(|list| list.split(';').any(|prefix| {
        !prefix.is_empty() && (prefix == "*" || key.get(..prefix.len()).is_some_and(|s| s.eq_ignore_ascii_case(prefix)))
    }))
}

/// Strictly convert POSIX drive/tmp paths (and colon-separated lists of them) inside an
/// environment variable value passed to an external native Windows program.
pub fn convert_env_val_with_env(k: &str, v: &str, no_pathconv: bool, excl: Option<&str>) -> String {
    if !IS_WIN || no_pathconv || v.is_empty() || env_conv_excluded(k, excl) {
        return v.to_string();
    }
    if k.eq_ignore_ascii_case("PATH")
        || k.eq_ignore_ascii_case("SHLVL")
        || k.eq_ignore_ascii_case("TERM")
        || k.eq_ignore_ascii_case("TZ")
        || k.eq_ignore_ascii_case("LANG")
        || k.to_ascii_uppercase().starts_with("LC_")
        || k.eq_ignore_ascii_case("MSYS_NO_PATHCONV")
        || k.eq_ignore_ascii_case("MSYS2_ENV_CONV_EXCL")
        || k.eq_ignore_ascii_case("MSYS2_ARG_CONV_EXCL")
        || k.to_ascii_uppercase().starts_with("FLASH_SH_")
    {
        return v.to_string();
    }
    if k.eq_ignore_ascii_case("HOME") && v.starts_with('/') && !v.contains(':') {
        return to_native(v);
    }
    if let Some(list) = convert_path_list_w(v, true, None) {
        return list;
    }
    if !v.contains(':') && looks_posix_path(v) {
        return posix_to_native_w(v, true, None);
    }
    v.to_string()
}

/// Logical path normalisation: removes `.` and resolves `..` textually (like `cd` without -P).
pub fn normalize(p: &Path) -> PathBuf {
    use std::path::Component;
    let mut parts: Vec<Component> = Vec::new();
    for c in p.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => match parts.last() {
                Some(Component::Normal(_)) => {
                    parts.pop();
                }
                Some(Component::RootDir) => {}
                Some(Component::Prefix(_)) | Some(Component::ParentDir) | None => {
                    parts.push(Component::ParentDir);
                }
                Some(Component::CurDir) => unreachable!(),
            },
            other => parts.push(other),
        }
    }
    let mut out = PathBuf::new();
    for c in parts {
        out.push(c.as_os_str());
    }
    if out.as_os_str().is_empty() {
        out.push(".");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn win_conv() {
        assert_eq!(convert_arg_w("//c", true, Some("T")), "/c");
        assert_eq!(convert_arg_w("///c", true, Some("T")), "//c");
        assert_eq!(convert_arg_w("//server/share", true, Some("T")), "//server/share");
        let tmp = r"C:\Users\me\AppData\Local\Temp";
        let t = Some(tmp);
        assert_eq!(posix_to_native_w("/c/Users/x", true, t), r"C:\Users\x");
        assert_eq!(posix_to_native_w("/d", true, t), r"D:\");
        assert_eq!(posix_to_native_w("/tmp/a/b", true, t), format!(r"{}\a\b", tmp));
        assert_eq!(posix_to_native_w("/dev/null", true, t), "NUL");
        assert_eq!(posix_to_native_w("src/main.rs", true, t), "src/main.rs");
        assert_eq!(native_to_posix_w(r"C:\Users\x", true), "/c/Users/x");
        assert_eq!(native_to_posix_w(r"C:\", true), "/c");
        assert_eq!(native_to_posix_w(r"\\?\D:\proj\a", true), "/d/proj/a");
        assert_eq!(convert_arg_w("/c/x/y", true, t), r"C:\x\y");
        assert_eq!(convert_arg_w("--out=/c/x", true, t), r"--out=C:\x");
        assert_eq!(convert_arg_w("--out=/tmp/a", true, t), format!(r"--out={}\a", tmp));
        assert_eq!(convert_arg_w("/tmp-other", true, t), "/tmp-other");
        assert_eq!(convert_arg_w("/?", true, t), "/?");
        assert_eq!(convert_arg_w("s/a/b/", true, t), "s/a/b/");
        assert_eq!(convert_arg_w("/c/x", false, t), "/c/x");
        assert_eq!(convert_arg_w("/c/a:/d/b", true, t), r"C:\a;D:\b");
        assert_eq!(convert_arg_w("--path=/c/a:/d/b", true, t), r"--path=C:\a;D:\b");
        assert_eq!(convert_arg_w("/c/src:/app", true, t), "/c/src:/app");
        assert!(arg_conv_excluded("/c/a", true, None));
        assert!(arg_conv_excluded("/c/a", false, Some("*")));
        assert!(arg_conv_excluded("/c/a", false, Some("/d;/c")));
        assert!(!arg_conv_excluded("/c/a", false, Some("/d")));
    }
    #[test]
    fn norm() {
        assert_eq!(normalize(Path::new("/a/b/../c/./d")), PathBuf::from("/a/c/d"));
        assert_eq!(normalize(Path::new("../../a")), PathBuf::from("../../a"));
        assert_eq!(normalize(Path::new("/../a")), PathBuf::from("/a"));
        assert_eq!(normalize(Path::new("a/../../b")), PathBuf::from("../b"));
        assert_eq!(normalize(Path::new("/")), PathBuf::from("/"));
        assert_eq!(normalize(Path::new(".")), PathBuf::from("."));
    }
    #[test]
    fn literal_pua_and_utf8_paths() {
        assert_eq!(decode_native_path("合并.txt").as_ref(), "合并.txt");
        let lit_pua = crate::shell::encode_raw_bytes("\u{10FF80}.txt".as_bytes());
        assert!(!crate::shell::has_raw_bytes(&lit_pua));
        assert_eq!(decode_native_path(&lit_pua).as_ref(), "\u{10FF80}.txt");
        let lit_esc = crate::shell::encode_raw_bytes("\u{10FF7F}.txt".as_bytes());
        assert!(!crate::shell::has_raw_bytes(&lit_esc));
        assert_eq!(decode_native_path(&lit_esc).as_ref(), "\u{10FF7F}.txt");
        // convert_arg must leave raw-byte arguments intact (no codepage rewriting).
        let raw_cp936 = crate::shell::encode_raw_bytes(b"\xba\xcf\xb2\xa2.txt");
        assert_eq!(convert_arg_w(&raw_cp936, true, Some("T")), raw_cp936);
    }
    #[cfg(windows)]
    #[test]
    fn win_cp936_decode_strict() {
        assert_eq!(decode_bytes_with_codepage(936, b"\xba\xcf\xb2\xa2.txt").as_deref(), Some("合并.txt"));
        assert_eq!(decode_bytes_with_codepage(936, b"\xba\xcf \xb2\xa2.txt").as_deref(), Some("合 并.txt"));
        assert_eq!(decode_bytes_with_codepage(936, b"/c/dir/\xba\xcf\xb2\xa2.txt").as_deref(), Some("/c/dir/合并.txt"));
        // DBCS character whose trail byte is 0x5C ('\'): GBK 0x81 0x5C = U+4E57 ('乘').
        assert_eq!(decode_bytes_with_codepage(936, b"\x81\\a.txt").as_deref(), Some("\u{4E57}a.txt"));
        assert_eq!(decode_bytes_with_codepage(936, b"").as_deref(), Some(""));
        // Invalid / truncated / embedded NUL / disallowed codepages must fail strictly.
        assert_eq!(decode_bytes_with_codepage(936, b"\xba"), None);
        assert_eq!(decode_bytes_with_codepage(936, b"\xff\xfe"), None);
        assert_eq!(decode_bytes_with_codepage(936, b"\xba\xcf\x00.txt"), None);
        assert_eq!(decode_bytes_with_codepage(936, b"a\x00b"), None);
        assert_eq!(decode_bytes_with_codepage(0, b"abc"), None);
        assert_eq!(decode_bytes_with_codepage(65001, b"abc"), None);
    }
    #[cfg(windows)]
    #[test]
    fn win_cp936_segments_and_posix() {
        let enc = crate::shell::encode_raw_bytes(b"\xba\xcf\xb2\xa2.txt");
        assert!(crate::shell::has_raw_tunnel(&enc));
        assert!(crate::shell::has_raw_bytes(&enc));
        assert_eq!(decode_segments_with_codepage(936, &enc).as_deref(), Some("合并.txt"));

        let posix_drive = crate::shell::encode_raw_bytes(b"/c/dir/\xba\xcf\xb2\xa2.txt");
        let dec = decode_segments_with_codepage(936, &posix_drive).unwrap();
        assert_eq!(posix_to_native_w(&dec, true, None), r"C:\dir\合并.txt");

        let posix_tmp = crate::shell::encode_raw_bytes(b"/tmp/\xba\xcf\xb2\xa2.txt");
        let dec_tmp = decode_segments_with_codepage(936, &posix_tmp).unwrap();
        assert_eq!(posix_to_native_w(&dec_tmp, true, Some(r"C:\Temp")), r"C:\Temp\合并.txt");

        // Mixed UTF-8 directory prefix + CP936 leaf stays lossless on both sides.
        let mixed = format!("/tmp/测试/{}", enc);
        assert_eq!(decode_segments_with_codepage(936, &mixed).as_deref(), Some("/tmp/测试/合并.txt"));

        // DBCS 0x5C trail byte after POSIX slash survives intact.
        let slash_trail = crate::shell::encode_raw_bytes(b"/c/dir/\x81\\a.txt");
        let dec_trail = decode_segments_with_codepage(936, &slash_trail).unwrap();
        assert_eq!(posix_to_native_w(&dec_trail, true, None), "C:\\dir\\\u{4E57}a.txt");

        // Invalid raw segment or embedded NUL fails atomically.
        let bad_seg = format!("/tmp/测试/{}", crate::shell::encode_raw_bytes(b"\xff\xfe"));
        assert_eq!(decode_segments_with_codepage(936, &bad_seg), None);
        assert_eq!(decode_segments_with_codepage(936, &format!("a\0/{}", enc)), None);
    }
    #[cfg(windows)]
    #[test]
    fn win_codepage_collection() {
        assert_eq!(collect_codepages([936, 936, 936]), ([936, 0, 0], 1));
        assert_eq!(collect_codepages([65001, 936, 936]), ([936, 0, 0], 1));
        assert_eq!(collect_codepages([0, 437, 1252]), ([437, 1252, 0], 2));
        assert_eq!(collect_codepages([936, 437, 1252]), ([936, 437, 1252], 3));
        assert_eq!(collect_codepages([0, 65001, 65001]), ([0, 0, 0], 0));
    }
}

// ------------------------------------------------------------------ cygpath (r4)

#[cfg(windows)]
fn cygpath_name(cwd: &Path, native: &str, short: bool) -> Option<String> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{GetLongPathNameW, GetShortPathNameW};
    if native.is_empty() || native.contains('\0') { return None; }
    let relative = !Path::new(native).has_root() && !drive_relative(native);
    let full = if relative { cwd.join(native) } else { PathBuf::from(native) };
    let input: Vec<u16> = full.as_os_str().encode_wide().chain([0]).collect();
    let convert = if short { GetShortPathNameW } else { GetLongPathNameW };
    let mut buf = vec![0u16; 260];
    loop {
        // SAFETY: input is NUL terminated and the buffer length is in WCHARs.
        let n = unsafe { convert(input.as_ptr(), buf.as_mut_ptr(), buf.len() as u32) } as usize;
        if n == 0 { return None; }
        if n < buf.len() {
            let name = String::from_utf16(&buf[..n]).ok()?;
            if !relative { return Some(name); }
            // Shortening can rename cwd components too. Remove them by count.
            let mut parts = Path::new(&name).components();
            for _ in cwd.components() { parts.next()?; }
            let tail = parts.as_path().to_str()?;
            return (!tail.is_empty()).then(|| tail.to_owned());
        }
        // On insufficient space the returned size includes the terminator.
        buf.resize(n, 0);
    }
}

fn cygpath_type(name: &str) -> Option<char> {
    match name {
        "unix" => Some('u'),
        "windows" => Some('w'),
        "mixed" => Some('m'),
        "dos" => Some('d'),
        _ => None,
    }
}

/// Convert individual paths or path lists using Git for Windows conventions.
#[inline(never)]
pub fn cygpath(args: &[String], io: &crate::shell::Io, cwd: &Path) -> i32 {
    let mut mode = 'u';
    let (mut abs, mut list, mut long) = (false, false, false);
    let mut paths = vec![];
    let mut args = args.iter().map(String::as_str);
    while let Some(a) = args.next() {
        let mut kind = None;
        match a {
            "--" => { paths.extend(args); break; }
            "--unix" => mode = 'u',
            "--windows" => mode = 'w',
            "--mixed" => mode = 'm',
            "--dos" => mode = 'd',
            "--absolute" => abs = true,
            "--path" => list = true,
            "--long-name" => long = true,
            "--type" => kind = Some(args.next().unwrap_or("")),
            s if s.starts_with("--type=") => kind = Some(&s[7..]),
            s if s.starts_with("--") => {
                io.errf(format_args!("cygpath: unrecognized option '{}'\n", s));
                return 1;
            }
            s if s.starts_with('-') && s.len() > 1 => {
                let mut flags = s[1..].chars();
                while let Some(c) = flags.next() {
                    match c {
                        'u' | 'w' | 'm' | 'd' => mode = c,
                        'a' => abs = true,
                        'p' => list = true,
                        'l' => long = true,
                        't' => {
                            let rest = flags.as_str();
                            kind = Some(if rest.is_empty() { args.next().unwrap_or("") } else { rest });
                            break;
                        }
                        _ => {
                            io.errf(format_args!("cygpath: invalid option -- '{}'\n", c));
                            return 1;
                        }
                    }
                }
            }
            _ => paths.push(a),
        }
        if let Some(name) = kind {
            let Some(ty) = cygpath_type(name) else {
                io.errf(format_args!("cygpath: invalid type '{}'\n", name));
                return 1;
            };
            mode = ty;
        }
    }
    if paths.is_empty() {
        io.err("cygpath: no path given\n");
        return 1;
    }
    let mut out = String::new();
    for operand in paths {
        let parts = if !list { vec![operand.to_owned()] }
            else if mode == 'u' { operand.split(';').map(str::to_owned).collect() }
            // -wp/-mp read a POSIX list. "a:" is a component and a
            // separator here, and an empty component denotes cwd.
            else { operand.split(':').map(|s| if s.is_empty() { ".".into() } else { s.to_owned() }).collect() };
        for (i, mut p) in parts.into_iter().enumerate() {
            if i != 0 { out.push(if mode == 'u' { ':' } else { ';' }); }
            let trailing = p.ends_with(['/', '\\']);
            if abs {
                let path = resolve_lexical(cwd, &p);
                if invalid_prefix(&path) {
                    io.errf(format_args!("cygpath: '{}': No such file or directory\n", p));
                    return 1;
                }
                p = disk_name(normalize(&path).as_os_str()).into_owned();
            } else if IS_WIN && crate::shell::has_raw_tunnel(&p) {
                p = decode_native_path(&p).into_owned();
            }
            if IS_WIN && !abs && p.split(['/', '\\']).any(|part| matches!(part, "." | "..")) {
                let path = Path::new(&p);
                if path.is_absolute() {
                    // Native absolute paths need no filesystem lookup, even
                    // when an intermediate directory does not exist.
                    p = disk_name(normalize(path).as_os_str()).into_owned();
                } else if matches!(mode, 'm' | 'w') && !path.has_root() && !drive_relative(&p) {
                    // Windows output stays relative for paths inside cwd,
                    // including "../work/dir/../file" from within work.
                    if p.contains("..") && invalid_prefix(&resolve_native(cwd, &p)) {
                        io.errf(format_args!("cygpath: error converting \"{}\" - No such file or directory\n", p));
                        return 1;
                    }
                    let full = normalize(&cwd.join(path));
                    let rel = full.strip_prefix(cwd).unwrap_or(&full);
                    p = if rel.as_os_str().is_empty() { ".".into() }
                        else { disk_name(rel.as_os_str()).into_owned() };
                }
                if trailing && !p.ends_with(['/', '\\']) { p.push('\\'); }
            }
            let native = posix_to_native_w(&p, true, None);
            #[cfg(windows)]
            let native = if long || mode == 'd' {
                cygpath_name(cwd, &native, mode == 'd').unwrap_or(native)
            } else { native };
            #[cfg(not(windows))]
            let _ = long;
            let mut result = match mode {
                'w' | 'd' => native.replace('/', "\\"),
                'm' => native.replace('\\', "/"),
                _ if native == "NUL" && p == "/dev/null" => p,
                _ => native_to_posix_w(&native, true),
            };
            if mode == 'u' && trailing && !result.ends_with('/') { result.push('/'); }
            out.push_str(&result);
        }
        out.push('\n');
    }
    io.out(&out);
    0
}
