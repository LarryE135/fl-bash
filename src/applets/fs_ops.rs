//! Lean, zero-extra-dep, in-process filesystem applets:
//! `mkdir`, `rm`, `rmdir`, `cp`, `mv`, `touch`, `ls`, `ln`, `realpath`, `mktemp`, `du`.
use crate::applets::{small::write_text, sys_ops};
use crate::path;
use crate::shell::Io;
use std::fmt::Write as _;
use std::fs::{self, File, OpenOptions};
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

fn io_err(e: &std::io::Error) -> String {
    crate::shell::io_err_text(e)
}

#[cold]
#[inline(never)]
fn err_act(io: &Io, pfx: &str, p: &str, e: &std::io::Error) {
    io.errf(format_args!("{} '{}': {}\n", pfx, p, io_err(e)));
}

/// Prompt on stderr and read one line from fd 0; returns true iff response starts with 'y'/'Y'.
/// At EOF (non-interactive / /dev/null / tool calls), safely returns false.
#[inline(never)]
fn confirm_prompt(io: &Io, prompt: std::fmt::Arguments<'_>) -> bool {
    crate::shell::flush_out();
    io.errf(prompt);
    let mut line = Vec::new();
    let mut b = [0u8; 1];
    if let Some(mut f) = io.fds[0].as_deref() {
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

#[cfg(not(unix))]
fn is_win_exe(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.ends_with(".exe") || lower.ends_with(".bat") || lower.ends_with(".cmd") || lower.ends_with(".com")
}

#[cfg(windows)]
fn open_for_id(p: &Path, follow: bool) -> Option<File> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::{FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT};
    let flags = FILE_FLAG_BACKUP_SEMANTICS | if follow { 0 } else { FILE_FLAG_OPEN_REPARSE_POINT };
    OpenOptions::new().access_mode(0).custom_flags(flags).open(p).ok()
}

/// Return `(dev/volume, ino/file_index, nlink)` for `p` (`follow` = follow symlinks).
pub(super) fn file_id_nlink(p: &Path, follow: bool) -> Option<(u64, u64, u64)> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let m = if follow { fs::metadata(p) } else { fs::symlink_metadata(p) }.ok()?;
        Some((m.dev(), m.ino(), m.nlink()))
    }
    #[cfg(windows)]
    {
        handle_id(&open_for_id(p, follow)?).ok()
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (p, follow);
        None
    }
}

fn handle_id(file: &File) -> std::io::Result<(u64, u64, u64)> {
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::{GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION};
        let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
        if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
            return Err(std::io::Error::last_os_error());
        }
        let idx = ((info.nFileIndexHigh as u64) << 32) | info.nFileIndexLow as u64;
        Ok((info.dwVolumeSerialNumber as u64, idx, info.nNumberOfLinks as u64))
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let m = file.metadata()?;
        Ok((m.dev(), m.ino(), m.nlink()))
    }
}

pub(crate) fn same_file_id(a: &Path, b: &Path, follow_a: bool, follow_b: bool) -> bool {
    match (file_id_nlink(a, follow_a), file_id_nlink(b, follow_b)) {
        (Some((d1, i1, _)), Some((d2, i2, _))) => d1 == d2 && i1 == i2,
        _ => false,
    }
}

// Ask the directory for the stored name. A case variant or DOS short name can
// address the same entry, while two hard links to one file are distinct entries.
// Unlike canonicalize(), this does not follow a final symlink or junction.
#[cfg(windows)]
fn win_entry_names(p: &Path) -> Option<(std::ffi::OsString, std::ffi::OsString)> {
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows_sys::Win32::Storage::FileSystem::{FindClose, FindFirstFileW, WIN32_FIND_DATAW};
    if p.file_name()?.as_encoded_bytes().iter().any(|b| matches!(b, b'*' | b'?')) {
        return None;
    }
    // FindFirstFileW does not get std::fs's automatic long-path prefix.
    let long;
    let p = if p.as_os_str().as_encoded_bytes().len() >= 260 {
        long = path::win_verbatim(p.to_owned());
        &long
    } else {
        p
    };
    let wide: Vec<_> = p.as_os_str().encode_wide().chain([0]).collect();
    let mut data = WIN32_FIND_DATAW::default();
    // SAFETY: wide is NUL terminated, data is writable, and a successful
    // search handle is closed exactly once before we inspect the result.
    let handle = unsafe { FindFirstFileW(wide.as_ptr(), &mut data) };
    if handle == INVALID_HANDLE_VALUE {
        return None;
    }
    unsafe { FindClose(handle) };
    let name = |buf: &[u16]| {
        let n = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        std::ffi::OsString::from_wide(&buf[..n])
    };
    Some((name(&data.cFileName), name(&data.cAlternateFileName)))
}

fn same_dir_entry(a: &Path, b: &Path) -> bool {
    let na = path::normalize(a);
    let nb = path::normalize(b);
    let (Some(fa), Some(fb)) = (na.file_name(), nb.file_name()) else {
        return false;
    };
    if fa != fb {
        #[cfg(not(windows))]
        return false;
        #[cfg(windows)]
        {
            // Check the (often absent) destination first. With one link the
            // ID is unambiguous. For hard links also compare stored names.
            let Some((dev, ino, links)) = file_id_nlink(&nb, false) else { return false };
            if !file_id_nlink(&na, false).is_some_and(|(d, i, _)| (d, i) == (dev, ino)) {
                return false;
            }
            if links == 1 { return true; }
            if let (Some((x, _)), Some((y, _))) = (win_entry_names(&na), win_entry_names(&nb)) {
                if x != y { return false; }
            }
        }
    }
    let pa = na.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or_else(|| Path::new("."));
    let pb = nb.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or_else(|| Path::new("."));
    same_file_id(pa, pb, true, true)
}

#[cfg(windows)]
fn win_case_eq(x: &std::ffi::OsStr, y: &std::ffi::OsStr) -> bool {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Globalization::{CompareStringOrdinal, CSTR_EQUAL};
    if x.as_encoded_bytes().is_ascii() && y.as_encoded_bytes().is_ascii() {
        return x.eq_ignore_ascii_case(y);
    }
    // Avoid expanding a single filename character such as ß into two.
    let a: Vec<_> = x.encode_wide().collect();
    let b: Vec<_> = y.encode_wide().collect();
    // SAFETY: both buffers live through the call and lengths are in UTF-16 units.
    !a.is_empty() && a.len() == b.len() && unsafe {
        CompareStringOrdinal(a.as_ptr(), a.len() as i32, b.as_ptr(), b.len() as i32, 1) == CSTR_EQUAL
    }
}

// FindFirstFileW rejects trailing separators. Compare the requested name
// with the stored long name, even if the source was given as an 8.3 alias.
// Never rename the long entry to a case variant of its short alias.
fn win_case_rename(a: &Path, b: &Path) -> bool {
    #[cfg(windows)]
    if let (Some(x), Some(y)) = (a.file_name(), b.file_name()) {
        return x != y && same_dir_entry(a, b)
            && win_entry_names(&path::normalize(a)).is_some_and(|(stored, _)| {
                win_case_eq(y, &stored) && (y != stored || win_case_eq(x, &stored))
            });
    }
    #[cfg(not(windows))]
    let _ = (a, b);
    false
}

// ========================================================================= mkdir

// The second value says whether to retain a kernel-inherited setgid bit.
fn parse_mkdir_mode(ms: &str) -> Result<(u32, bool), String> {
    let digits = ms.strip_prefix('=').unwrap_or(ms);
    if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) {
        return u32::from_str_radix(digits, 8)
            .ok()
            .filter(|&m| m <= 0o7777)
            .map(|m| (m, digits.len() <= 4 && !ms.starts_with('=')))
            .ok_or_else(|| format!("invalid mode '{}'", ms));
    }
    let mut bits = crate::builtins::apply_symbolic_mode(0o777, ms, crate::umask::effective(), true)?;
    // A directory's g=rx leaves setgid alone. Only an explicit operation
    // on 's' for the group changes it, including in chained clauses.
    let mut setgid = None;
    for clause in ms.split(',') {
        let (who, ops) = clause.split_at(clause.find(['+', '-', '=']).unwrap_or(clause.len()));
        if !who.is_empty() && !who.contains(['g', 'a']) { continue; }
        let mut op = '+';
        for ch in ops.chars() {
            match ch {
                '+' | '-' | '=' => op = ch,
                's' => setgid = Some(op != '-'),
                _ => {}
            }
        }
    }
    if let Some(set) = setgid {
        if set { bits |= 0o2000; } else { bits &= !0o2000; }
    }
    Ok((bits, setgid.is_none()))
}

#[cfg(unix)]
fn finish_mkdir(p: &Path, mode: Option<(u32, bool)>, intermediate: bool) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let (mut bits, inherit) = if intermediate {
        let mask = crate::umask::effective();
        if mask & 0o300 == 0 && crate::umask::override_mask().is_none() {
            return Ok(());
        }
        ((0o777 & !mask) | 0o300, true)
    } else if let Some(mode) = mode {
        mode
    } else if let Some(mask) = crate::umask::override_mask() {
        (0o777 & !mask, true)
    } else {
        return Ok(());
    };
    if inherit {
        bits |= fs::metadata(p)?.permissions().mode() & 0o2000;
    }
    fs::set_permissions(p, fs::Permissions::from_mode(bits))
}

#[inline(never)]
pub fn mkdir(args: &[String], io: &Io, cwd: &Path) -> i32 {
    let (mut parents, mut verbose) = (false, false);
    let mut mode = None;
    let mut dirs = Vec::new();
    let mut done = false;
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        if !done && a == "--" {
            done = true;
        } else if !done && a.starts_with('-') && a.len() > 1 {
            if a == "--parents" {
                parents = true;
            } else if a == "--verbose" {
                verbose = true;
            } else if a == "-m" || a == "--mode" {
                i += 1;
                let Some(ms) = args.get(i) else {
                    io.errf(format_args!("mkdir: option '{}' requires an argument\n", a));
                    return 1;
                };
                match parse_mkdir_mode(ms) {
                    Ok(m) => mode = Some(m),
                    Err(e) => { crate::applets::err_msg(io, "mkdir", &(e)); return 1; }
                }
            } else if let Some(ms) = a.strip_prefix("--mode=") {
                match parse_mkdir_mode(ms) {
                    Ok(m) => mode = Some(m),
                    Err(e) => { crate::applets::err_msg(io, "mkdir", &(e)); return 1; }
                }
            } else if !a.starts_with("--") {
                let bytes = a.as_bytes();
                let mut k = 1;
                while k < bytes.len() {
                    match bytes[k] {
                        b'p' => parents = true,
                        b'v' => verbose = true,
                        b'm' => {
                            let ms = if k + 1 < bytes.len() {
                                Some(&a[k + 1..])
                            } else {
                                i += 1;
                                args.get(i).map(|s| s.as_str())
                            };
                            let Some(ms) = ms else {
                                io.err("mkdir: option requires an argument -- 'm'\n");
                                return 1;
                            };
                            match parse_mkdir_mode(ms) {
                                Ok(m) => mode = Some(m),
                                Err(e) => { crate::applets::err_msg(io, "mkdir", &(e)); return 1; }
                            }
                            break;
                        }
                        c => {
                            crate::applets::err_invalid_opt(io, "mkdir", c as char);
                            return 1;
                        }
                    }
                    k += 1;
                }
            } else {
                crate::applets::err_unrec_opt(io, "mkdir", a);
                return 1;
            }
        } else {
            dirs.push(a.to_string());
        }
        i += 1;
    }
    if dirs.is_empty() {
        io.err("mkdir: missing operand\n");
        return 1;
    }
    let mut st = 0;
    for d in dirs {
        if d.is_empty() {
            err_act(io, "mkdir: cannot create directory", &d, &std::io::Error::from(std::io::ErrorKind::NotFound));
            st = 1;
            continue;
        }
        let p = path::resolve(cwd, &d);
        if parents {
            // Walk components preserving original display slices (never rewriting `\` on Unix)
            // and giving intermediate directories u+wx under restrictive umask (POSIX / GNU).
            // Decode shell raw-byte tunnel first so Windows DBCS trail byte 0x5C (`\`) is never
            // split as a path separator, and resolve each slice with `resolve_decoded` so literal
            // PUA-B characters are never double-decoded.
            let d_dec = path::decode_path(&d);
            let is_sep = |b: u8| b == b'/' || (path::IS_WIN && b == b'\\');
            let bytes = d_dec.as_bytes();
            let mut pos = 0usize;
            if path::IS_WIN && bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
                pos = 2;
            }
            while pos < bytes.len() && is_sep(bytes[pos]) {
                pos += 1;
            }
            let mut comps: Vec<&str> = Vec::new();
            while pos < bytes.len() {
                while pos < bytes.len() && !is_sep(bytes[pos]) {
                    pos += 1;
                }
                let end = pos;
                while pos < bytes.len() && is_sep(bytes[pos]) {
                    pos += 1;
                }
                if pos < bytes.len() {
                    comps.push(&d_dec[..end]);
                } else {
                    comps.push(&d_dec);
                }
            }
            let last_idx = comps.len().saturating_sub(1);
            for (ci, cur_disp) in comps.iter().enumerate() {
                let is_last = ci == last_idx;
                let cur_p = path::resolve_decoded(cwd, cur_disp);
                if cur_p.is_dir() {
                    continue;
                }
                if ci == 0 {
                    if let Some(par) = cur_p.parent() {
                        if !par.as_os_str().is_empty() && !par.is_dir() {
                            let _ = create_dir_all_masked(par);
                        }
                    }
                }
                match fs::create_dir(&cur_p) {
                    Ok(()) => {
                        #[cfg(unix)]
                        if let Err(e) = finish_mkdir(&cur_p, mode, !is_last) {
                            err_act(io, "mkdir: cannot set permissions of", cur_disp, &e);
                            st = 1;
                            break;
                        }
                        #[cfg(not(unix))]
                        let _ = (mode, is_last);
                        if verbose {
                            io.outf(format_args!("mkdir: created directory '{}'\n", cur_disp));
                        }
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && cur_p.is_dir() => {}
                    Err(e) => {
                        err_act(io, "mkdir: cannot create directory", cur_disp, &e);
                        st = 1;
                        break;
                    }
                }
            }
            continue;
        }
        match fs::create_dir(&p) {
            Ok(()) => {
                #[cfg(unix)]
                if let Err(e) = finish_mkdir(&p, mode, false) {
                    err_act(io, "mkdir: cannot set permissions of", &d, &e);
                    st = 1;
                    continue;
                }
                if verbose {
                    io.outf(format_args!("mkdir: created directory '{}'\n", d));
                }
            }
            Err(e) => {
                err_act(io, "mkdir: cannot create directory", &d, &e);
                st = 1;
            }
        }
    }
    st
}

// ========================================================================= rmdir

// RemoveDirectoryW denies removal of a read-only directory or junction.
// Retry on the entry's own handle without touching any target attributes.
pub(super) fn remove_dir_entry(p: &Path) -> std::io::Result<()> {
    let r = fs::remove_dir(p);
    #[cfg(windows)]
    if matches!(&r, Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied) {
        use std::os::windows::{fs::{FileTypeExt, OpenOptionsExt}, io::AsRawHandle};
        use windows_sys::Win32::Storage::FileSystem::*;
        let f = OpenOptions::new().access_mode(DELETE | FILE_READ_ATTRIBUTES)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT).open(p)?;
        let m = f.metadata()?;
        if m.permissions().readonly() && (m.is_dir() || m.file_type().is_symlink_dir()) {
            let info = FILE_DISPOSITION_INFO_EX {
                Flags: FILE_DISPOSITION_FLAG_DELETE | FILE_DISPOSITION_FLAG_IGNORE_READONLY_ATTRIBUTE
                    | FILE_DISPOSITION_FLAG_POSIX_SEMANTICS,
            };
            // SAFETY: f owns a live DELETE handle and info has the layout
            // required by FileDispositionInfoEx for the duration of the call.
            if unsafe { SetFileInformationByHandle(f.as_raw_handle(), FileDispositionInfoEx,
                (&info as *const FILE_DISPOSITION_INFO_EX).cast(), std::mem::size_of_val(&info) as u32) } == 0
            {
                return Err(std::io::Error::last_os_error());
            }
            return Ok(());
        }
    }
    r
}

fn remove_entry(p: &Path) -> std::io::Result<()> {
    fs::remove_file(p).or_else(|_| remove_dir_entry(p))
}

#[inline(never)]
pub fn rmdir(args: &[String], io: &Io, cwd: &Path) -> i32 {
    let (mut parents, mut ignore_non_empty, mut verbose) = (false, false, false);
    let mut dirs = Vec::new();
    let mut done = false;
    for a in args {
        if !done && a == "--" {
            done = true;
        } else if !done && a.starts_with('-') && a.len() > 1 {
            match a.as_str() {
                "-p" | "--parents" => parents = true,
                "-v" | "--verbose" => verbose = true,
                "--ignore-fail-on-non-empty" => ignore_non_empty = true,
                s if !s.starts_with("--") => {
                    for c in s[1..].chars() {
                        match c {
                            'p' => parents = true,
                            'v' => verbose = true,
                            _ => {
                                crate::applets::err_invalid_opt(io, "rmdir", c);
                                return 1;
                            }
                        }
                    }
                }
                _ => {
                    crate::applets::err_unrec_opt(io, "rmdir", a);
                    return 1;
                }
            }
        } else {
            dirs.push(a.clone());
        }
    }
    if dirs.is_empty() {
        io.err("rmdir: missing operand\n");
        return 1;
    }
    let is_sep = |c: char| c == '/' || (path::IS_WIN && c == '\\');
    let mut st = 0;
    for d in dirs {
        let mut cur_disp = path::decode_path(&d).into_owned();
        loop {
            if verbose {
                io.outf(format_args!("rmdir: removing directory, '{}'\n", cur_disp));
            }
            let trimmed = cur_disp.trim_end_matches(is_sep);
            let is_dot = trimmed == "."
                || (path::drive_relative(trimmed) && matches!(&trimmed[2..], "" | "." | ".."))
                || trimmed.ends_with("/.")
                || (path::IS_WIN && trimmed.ends_with("\\."));
            let res = if is_dot {
                Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "Invalid argument"))
            } else {
                let p = path::resolve_decoded(cwd, &cur_disp);
                if path::IS_WIN && p.is_symlink() {
                    Err(std::io::Error::new(std::io::ErrorKind::NotADirectory, "Not a directory"))
                } else {
                    remove_dir_entry(&p)
                }
            };
            match res {
                Ok(()) => {}
                Err(e) => {
                    let non_empty = e.kind() == std::io::ErrorKind::DirectoryNotEmpty || e.raw_os_error() == Some(145);
                    if !(ignore_non_empty && non_empty) {
                        err_act(io, "rmdir: failed to remove", &cur_disp, &e);
                        st = 1;
                    }
                    break;
                }
            }
            if !parents {
                break;
            }
            let next_disp = match trimmed.rfind(is_sep) {
                Some(0) => None,
                Some(idx) => {
                    let par_s = trimmed[..idx].trim_end_matches(is_sep);
                    if par_s.is_empty() || (path::drive_relative(par_s) && par_s.len() == 2) {
                        None
                    } else {
                        Some(par_s.to_string())
                    }
                }
                None => None,
            };
            match next_disp {
                Some(nd) => cur_disp = nd,
                None => break,
            }
        }
    }
    st
}

// ========================================================================= rm

#[cfg(unix)]
type RmFsDev = u64;
#[cfg(not(unix))]
type RmFsDev = Option<std::ffi::OsString>;

fn rm_fs_dev(p: &Path, meta: &fs::Metadata) -> RmFsDev {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let _ = p;
        meta.dev()
    }
    #[cfg(not(unix))]
    {
        let _ = meta;
        let canon = fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
        canon.components().next().map(|c| c.as_os_str().to_os_string())
    }
}

fn remove_tree(p: &Path, force: bool) -> std::io::Result<()> {
    remove_tree_dev(p, None, force, false, None, None)
}

fn remove_tree_dev(p: &Path, disp: Option<&str>, force: bool, verbose: bool, root_dev: Option<&RmFsDev>, io: Option<&Io>) -> std::io::Result<()> {
    let meta = match fs::symlink_metadata(p) {
        Ok(m) => m,
        Err(e) if force && e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    let ft = meta.file_type();
    if ft.is_symlink() {
        #[cfg(windows)]
        let r = remove_entry(p);
        #[cfg(not(windows))]
        let r = fs::remove_file(p);
        if r.is_ok() && verbose {
            if let (Some(io), Some(d)) = (io, disp) {
                io.outf(format_args!("removed '{}'\n", d));
            }
        }
        return r;
    }
    if ft.is_dir() {
        if let Some(rdev) = root_dev {
            if rm_fs_dev(p, &meta) != *rdev {
                if let (Some(io), Some(d)) = (io, disp) {
                    io.errf(format_args!("rm: skipping '{}', since it's on a different device\n", d));
                }
                return Err(std::io::Error::new(std::io::ErrorKind::Other, "different file system"));
            }
        }
        // read the whole directory first and close it before going down: holding one open
        // directory per level ran out of descriptors ("Too many open files") on deep trees
        let names: Vec<PathBuf> = fs::read_dir(p)?
            .map(|e| e.map(|e| path::win_verbatim_if_trailing(e.path())))
            .collect::<std::io::Result<_>>()?;
        let mut first_err: Option<std::io::Error> = None;
        for child in names {
            let child_disp = disp.map(|d| join_disp(d, &path::disk_name(child.file_name().unwrap_or_default())));
            if let Err(e) = remove_tree_dev(&child, child_disp.as_deref(), force, verbose, root_dev, io) {
                if first_err.is_none() {
                    first_err = Some(e);
                }
            }
        }
        if let Some(e) = first_err {
            return Err(e);
        }
        let r = remove_dir_entry(p);
        if r.is_ok() && verbose {
            if let (Some(io), Some(d)) = (io, disp) {
                io.outf(format_args!("removed directory '{}'\n", d));
            }
        }
        r
    } else {
        let r = fs::remove_file(p);
        if r.is_ok() && verbose {
            if let (Some(io), Some(d)) = (io, disp) {
                io.outf(format_args!("removed '{}'\n", d));
            }
        }
        r
    }
}

// A directory skipped on the way down suppresses the removal prompts for
// its ancestors. Still visit siblings, and don't treat a refusal as an error.
fn remove_tree_interactive(p: &Path, disp: &str, force: bool, verbose: bool, root_dev: Option<&RmFsDev>, io: &Io) -> std::io::Result<bool> {
    let meta = match fs::symlink_metadata(p) {
        Ok(m) => m,
        Err(e) if force && e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e),
    };
    let ft = meta.file_type();
    if ft.is_symlink() {
        if !confirm_prompt(io, format_args!("rm: remove symbolic link '{}'? ", disp)) {
            return Ok(false);
        }
        #[cfg(windows)]
        let r = remove_entry(p);
        #[cfg(not(windows))]
        let r = fs::remove_file(p);
        if r.is_ok() && verbose {
            io.outf(format_args!("removed '{}'\n", disp));
        }
        return r.map(|_| false);
    }
    if ft.is_dir() {
        if let Some(rdev) = root_dev {
            if rm_fs_dev(p, &meta) != *rdev {
                io.errf(format_args!("rm: skipping '{}', since it's on a different device\n", disp));
                return Err(std::io::Error::new(std::io::ErrorKind::Other, "different file system"));
            }
        }
        let mut ents: Vec<_> = fs::read_dir(p)?.collect::<std::io::Result<_>>()?;
        let empty = ents.is_empty();
        if !empty {
            if !confirm_prompt(io, format_args!("rm: descend into directory '{}'? ", disp)) {
                return Ok(true);
            }
            let mut skipped = false;
            let mut first_err = None;
            crate::applets::sort_dir_entries(&mut ents);
            for ent in ents {
                let name = path::disk_name(&ent.file_name()).into_owned();
                let child_disp = join_disp(disp, &name);
                let child_p = path::win_verbatim_if_trailing(ent.path());
                match remove_tree_interactive(&child_p, &child_disp, force, verbose, root_dev, io) {
                    Ok(skip) => skipped |= skip,
                    Err(e) if first_err.is_none() => first_err = Some(e),
                    Err(_) => {}
                }
            }
            if let Some(e) = first_err { return Err(e); }
            if skipped { return Ok(true); }
        }
        if !confirm_prompt(io, format_args!("rm: remove directory '{}'? ", disp)) {
            return Ok(empty);
        }
        let r = remove_dir_entry(p);
        if r.is_ok() && verbose {
            io.outf(format_args!("removed directory '{}'\n", disp));
        }
        r.map(|_| false)
    } else {
        if !confirm_prompt(io, format_args!("rm: remove regular file '{}'? ", disp)) {
            return Ok(false);
        }
        let r = fs::remove_file(p);
        if r.is_ok() && verbose {
            io.outf(format_args!("removed '{}'\n", disp));
        }
        r.map(|_| false)
    }
}

#[inline(never)]
pub fn rm(args: &[String], io: &Io, cwd: &Path) -> i32 {
    let (mut recursive, mut force, mut dir_ok, mut verbose) = (false, false, false, false);
    let mut interactive: u8 = 0; // 0=never, 1=-I (once), 2=-i (always)
    let mut no_preserve_root = false;
    let mut preserve_all = false;
    let mut one_fs = false;
    let mut files = Vec::new();
    let mut done = false;
    for a in args {
        if !done && a == "--" {
            done = true;
        } else if !done && a.starts_with('-') && a.len() > 1 {
            match a.as_str() {
                "--recursive" => recursive = true,
                "--force" => { force = true; interactive = 0; }
                "--dir" => dir_ok = true,
                "--verbose" => verbose = true,
                "--interactive" => { interactive = 2; force = false; }
                "--no-preserve-root" => no_preserve_root = true,
                "--preserve-root" | "--preserve-root=all" => {
                    no_preserve_root = false;
                    preserve_all = a.ends_with("=all");
                }
                "--one-file-system" => one_fs = true,
                s if s.starts_with("--interactive=") => {
                    match &s["--interactive=".len()..] {
                        "always" | "yes" => { interactive = 2; force = false; }
                        "once" => { interactive = 1; force = false; }
                        "never" | "no" | "none" => { interactive = 0; }
                        other => {
                            crate::applets::err_arg_for(io, "rm", &(other), "--interactive");
                            return 1;
                        }
                    }
                }
                s if !s.starts_with("--") => {
                    for c in s[1..].chars() {
                        match c {
                            'r' | 'R' => recursive = true,
                            'f' => { force = true; interactive = 0; }
                            'd' => dir_ok = true,
                            'v' => verbose = true,
                            'i' => { interactive = 2; force = false; }
                            'I' => { interactive = 1; force = false; }
                            _ => {
                                crate::applets::err_invalid_opt(io, "rm", c);
                                return 1;
                            }
                        }
                    }
                }
                _ => {
                    crate::applets::err_unrec_opt(io, "rm", a);
                    return 1;
                }
            }
        } else {
            files.push(a.clone());
        }
    }
    if files.is_empty() {
        if force {
            return 0;
        }
        io.err("rm: missing operand\n");
        return 1;
    }
    if interactive == 1 && (recursive || files.len() > 3) {
        if !confirm_prompt(io, format_args!("rm: remove {} argument{}? ", files.len(), if files.len() == 1 { "" } else { "s" })) {
            return 0;
        }
    }
    let mut st = 0;
    for f in files {
        let mut p = path::resolve(cwd, &f);
        let slash = has_trailing_slash(&f);
        if slash && p.parent().is_some() {
            // lstat("link/") can follow the link before we inspect its type.
            let trimmed = f.trim_end_matches(|c| c == '/' || (path::IS_WIN && c == '\\'));
            p = path::resolve(cwd, trimmed);
        }
        let meta = match fs::symlink_metadata(&p) {
            Ok(m) => m,
            Err(e) if force && (matches!(e.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory)
                || path::invalid_prefix(&p) || (path::IS_WIN && e.raw_os_error() == Some(123))) => continue,
            Err(e) => {
                err_act(io, "rm: cannot remove", &f, &e);
                st = 1;
                continue;
            }
        };
        // GNU rm: never `.` or `..` (also `dir/.`, `../..`), and with -r never the root
        if is_dot_or_dotdot(&f) {
            crate::applets::err_val(io, "rm", "refusing to remove '.' or '..' directory: skipping", &(f));
            st = 1;
            continue;
        }
        if recursive && !no_preserve_root && is_root_dir(&p) {
            if f == "/" {
                io.err("rm: it is dangerous to operate recursively on '/'\n");
            } else {
                io.errf(format_args!("rm: it is dangerous to operate recursively on '{}' (same as '/')\n", f));
            }
            io.err("rm: use --no-preserve-root to override this failsafe\n");
            st = 1;
            continue;
        }
        let ft = meta.file_type();
        // A trailing slash on a directory link must never trigger traversal.
        if slash && !ft.is_dir() {
            if force && !ft.is_symlink() {
                continue;
            }
            io.errf(format_args!("rm: cannot remove '{}': Not a directory\n", f));
            st = 1;
            continue;
        }
        if recursive && preserve_all && !no_preserve_root && ft.is_dir() {
            if let Some(parent) = p.parent() {
                match fs::metadata(parent) {
                    Ok(pm) if rm_fs_dev(parent, &pm) == rm_fs_dev(&p, &meta) => {}
                    Ok(_) => {
                        io.errf(format_args!("rm: skipping '{}', since it's on a different device\n", f));
                        st = 1;
                        continue;
                    }
                    Err(e) => {
                        err_act(io, "rm: cannot stat parent of", &f, &e);
                        st = 1;
                        continue;
                    }
                }
            }
        }
        let root_dev = if one_fs { Some(rm_fs_dev(&p, &meta)) } else { None };
        if interactive == 2 {
            if ft.is_dir() && !ft.is_symlink() {
                if recursive {
                    if let Err(e) = remove_tree_interactive(&p, &f, force, verbose, root_dev.as_ref(), io) {
                        if e.kind() != std::io::ErrorKind::Other {
                            err_act(io, "rm: cannot remove", &f, &e);
                        }
                        st = 1;
                    }
                    continue;
                } else if dir_ok {
                    if !confirm_prompt(io, format_args!("rm: remove directory '{}'? ", f)) {
                        continue;
                    }
                } else {
                    io.errf(format_args!("rm: cannot remove '{}': Is a directory\n", f));
                    st = 1;
                    continue;
                }
            } else {
                let kind = if ft.is_symlink() { "symbolic link" } else { "regular file" };
                if !confirm_prompt(io, format_args!("rm: remove {} '{}'? ", kind, f)) {
                    continue;
                }
            }
        }
        let res = if ft.is_symlink() {
            #[cfg(windows)]
            {
                remove_entry(&p)
            }
            #[cfg(not(windows))]
            {
                fs::remove_file(&p)
            }
        } else if ft.is_dir() {
            if recursive {
                remove_tree_dev(&p, Some(&f), force, verbose, root_dev.as_ref(), Some(io))
            } else if dir_ok {
                remove_dir_entry(&p)
            } else {
                io.errf(format_args!("rm: cannot remove '{}': Is a directory\n", f));
                st = 1;
                continue;
            }
        } else {
            fs::remove_file(&p)
        };
        match res {
            Ok(()) => {
                if verbose && !(ft.is_dir() && !ft.is_symlink() && recursive) {
                    if ft.is_dir() && !ft.is_symlink() {
                        io.outf(format_args!("removed directory '{}'\n", f));
                    } else {
                        io.outf(format_args!("removed '{}'\n", f));
                    }
                }
            }
            Err(e) => {
                if !(one_fs && e.kind() == std::io::ErrorKind::Other) {
                    err_act(io, "rm: cannot remove", &f, &e);
                }
                st = 1;
            }
        }
    }
    st
}

// ========================================================================= cp

#[derive(Clone, Copy, PartialEq, Eq)]
enum CpInter {
    Default,
    Ask,
    No,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CpUpd {
    All,
    Older,
    None,
    NoneFail,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CpDeref {
    Default,
    Never,
    CmdLine,
    Always,
}

#[derive(Clone)]
struct CpOpts<'a> {
    moving: bool,
    one_file_system: bool,
    sparse: bool,
    reflink: bool,
    recursive: bool,
    force: bool,
    remove_destination: bool,
    inter: CpInter,
    upd: CpUpd,
    preserve_mode: bool,
    default_mode: bool,
    preserve_times: bool,
    preserve_links: bool,
    hard_link: bool,
    symbolic_link_cwd: Option<&'a Path>,
    attributes_only: bool,
    verbose: bool,
    deref: CpDeref,
    backup: BackupMode,
    backup_suffix: String,
}

enum CopyErr {
    Msg(String),
    SilentFail,
}

impl From<String> for CopyErr {
    fn from(s: String) -> Self {
        CopyErr::Msg(s)
    }
}

#[inline(never)]
fn join_disp(base: &str, name: &str) -> String {
    let mut s = String::with_capacity(base.len() + name.len() + 1);
    s.push_str(base);
    if !(base.ends_with('/') || (path::IS_WIN && base.ends_with('\\'))) {
        s.push('/');
    }
    s.push_str(name);
    s
}

/// `mkdir -p`: every directory it creates gets the shell's umask (see umask.rs).
fn create_dir_all_masked(p: &Path) -> std::io::Result<()> {
    if crate::umask::override_mask().is_none() {
        return fs::create_dir_all(p);
    }
    let mut missing = Vec::new();
    let mut cur = Some(p);
    while let Some(c) = cur {
        if c.as_os_str().is_empty() || c.is_dir() {
            break;
        }
        missing.push(c.to_path_buf());
        cur = c.parent();
    }
    fs::create_dir_all(p)?;
    for d in missing {
        crate::umask::fix_new_path(&d, true);
    }
    Ok(())
}

#[cold]
#[inline(never)]
fn same_file_msg(a: &str, b: &str) -> String {
    format!("'{}' and '{}' are the same file", a, b)
}

#[cold]
#[inline(never)]
fn copy_io_err(pfx: &str, p: &str, e: &std::io::Error) -> CopyErr {
    CopyErr::Msg(format!("{} '{}': {}", pfx, p, io_err(e)))
}

// Following links (-aL/-aH) can put even singly linked files in this
// table. Avoid shifting a sorted vector for every file in a large tree.
type HardlinkMap = rustc_hash::FxHashMap<(u64, u64), PathBuf>;

// Only multi-source operations need this table. Numbered backups retain
// all earlier outputs and recursive directory operands are allowed to merge.
struct Outputs {
    written: rustc_hash::FxHashMap<std::ffi::OsString, usize>,
    // Keep source indices stable. Append successful outputs so a later
    // simple backup cannot silently replace one (e.g. mv -b a/x~ b/x dir).
    protected: Vec<PathBuf>,
}

impl Outputs {
    fn new(cwd: &Path, sources: &[String]) -> Self {
        Self {
            written: Default::default(),
            protected: sources.iter().map(|s| path::resolve(cwd, s)).collect(),
        }
    }

    fn key(path: &Path, track: bool, backup: BackupMode) -> Option<std::ffi::OsString> {
        if !track || backup == BackupMode::Numbered {
            return None;
        }
        let name = path.file_name()?;
        #[cfg(windows)]
        // New outputs cannot be aliases of an earlier entry. A negative
        // metadata lookup is cheaper than opening a directory search.
        if !matches!(fs::symlink_metadata(path), Err(e) if e.kind() == std::io::ErrorKind::NotFound) {
            if let Some((stored, _)) = win_entry_names(path) {
                return Some(stored);
            }
        }
        Some(name.into())
    }

    fn previous(&self, key: &Option<std::ffi::OsString>) -> Option<usize> {
        self.written.get(key.as_ref()?).copied()
    }

    fn record(&mut self, key: Option<std::ffi::OsString>, dst: &Path, idx: usize, backup: BackupMode) {
        // A later backup must not displace a previous output.
        if self.protected.len() > 1 && matches!(backup, BackupMode::Simple | BackupMode::Existing) {
            self.protected.push(dst.to_owned());
        }
        if let Some(key) = key {
            // A replacement can change the spelling of an existing entry.
            if path::IS_WIN && dst.file_name() != Path::new(&key).file_name() {
                if let Some(name) = dst.file_name() {
                    self.written.insert(Path::new(&key).with_file_name(name).into_os_string(), idx);
                }
            }
            self.written.insert(key, idx);
        }
    }
}

fn just_created(io: &Io, cmd: &str, dst: &str, src: &str) {
    io.errf(format_args!("{}: will not overwrite just-created '{}' with '{}'\n", cmd, dst, src));
}

static STAGE_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn unique_sibling_path(dst: &Path, tag: &str) -> PathBuf {
    let parent = dst.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or_else(|| Path::new("."));
    let pid = std::process::id();
    for _ in 0..64 {
        let seq = STAGE_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let tok = crate::shell::random_alnum(8);
        let cand = parent.join(format!(".flsh-{}-{}-{}-{}", tag, pid, seq, tok));
        if fs::symlink_metadata(&cand).is_err() {
            return cand;
        }
    }
    let seq = STAGE_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    parent.join(format!(".flsh-{}-{}-{}", tag, pid, seq))
}

// A backup suffix always names a sibling. GNU falls back to "~" for
// suffixes containing a directory component. Neither a junction nor an
// alternate data stream may redirect a generated name on Windows.
fn compute_backup_path(dst: &Path, mode: BackupMode, suffix: &str) -> Result<PathBuf, String> {
    // A trailing separator must not turn "dst~" into "dst/~".
    let leaf = dst.file_name().ok_or_else(|| format!("cannot backup '{}': Invalid argument", dst.display()))?;
    let mut name = dst.with_file_name(leaf).into_os_string();
    if matches!(mode, BackupMode::Existing | BackupMode::Numbered) {
        let next = next_numbered_backup(dst).map_err(|e| format!("cannot backup '{}': {}", dst.display(), io_err(&e)))?;
        if let Some(n) = next.or_else(|| (mode == BackupMode::Numbered).then(|| "1".to_string())) {
            name.push(format!(".~{}~", n));
            let bp = PathBuf::from(name);
            if !matches!(fs::symlink_metadata(&bp), Err(e) if e.kind() == std::io::ErrorKind::NotFound) {
                return Err(format!("cannot backup '{}': File exists", bp.display()));
            }
            return Ok(bp);
        }
    }
    let suffix = path::decode_path(suffix);
    if has_trailing_slash(&suffix) {
        return Err(format!("cannot backup '{}': Not a directory", dst.display()));
    }
    if suffix.is_empty() || suffix.contains('/') || (path::IS_WIN && suffix.contains(['\\', ':'])) {
        name.push("~");
    } else {
        name.push(join_disk_name(Path::new(""), &suffix));
    }
    Ok(path::win_verbatim_if_trailing(PathBuf::from(name)))
}

// Renaming a different hard link to a temporary name does not change the
// source. Protect the source entry itself, including paths through aliases.
pub(super) fn backup_conflicts_with_paths(bp: &Path, paths: &[PathBuf]) -> bool {
    if paths.is_empty() { return false; }
    // Filter the remaining operands against both spellings before doing
    // any more directory lookups. A batch can contain thousands of sources.
    #[cfg(windows)]
    let aliases = win_entry_names(bp);
    paths.iter().any(|s| {
        #[cfg(not(windows))]
        if s.file_name() != bp.file_name() { return false; }
        #[cfg(windows)]
        if let Some(name) = s.file_name() {
            let hit = match &aliases {
                Some((long, short)) => win_case_eq(name, long) || (!short.is_empty() && win_case_eq(name, short)),
                None => bp.file_name().is_some_and(|leaf| win_case_eq(name, leaf)),
            };
            if !hit { return false; }
        }
        same_dir_entry(s, bp)
    })
}

pub(crate) struct StagedBackup {
    dst: PathBuf,
    bp: PathBuf,
    saved_old_bp: Option<PathBuf>,
}

impl StagedBackup {
    pub(crate) fn stage(dst: &Path, bp: &Path, dst_disp: &str) -> Result<Self, String> {
        if same_dir_entry(dst, bp) {
            return Err(same_file_msg(dst_disp, &path::disk_name(bp.as_os_str())));
        }
        let dst_is_dir = fs::symlink_metadata(dst)
            .map(|m| !m.file_type().is_symlink() && m.file_type().is_dir())
            .unwrap_or(false);
        let mut saved_old_bp = None;
        if let Ok(bp_meta) = fs::symlink_metadata(bp) {
            let bp_is_dir = !bp_meta.file_type().is_symlink() && bp_meta.file_type().is_dir();
            if bp_is_dir && !dst_is_dir {
                return Err(format!("cannot backup '{}': Is a directory", dst_disp));
            }
            if !bp_is_dir && dst_is_dir {
                return Err(format!("cannot backup '{}': Not a directory", dst_disp));
            }
            if bp_is_dir && dst_is_dir {
                let empty = fs::read_dir(bp).map(|mut rd| rd.next().is_none()).unwrap_or(false);
                if !empty {
                    return Err(format!("cannot backup '{}': Directory not empty", dst_disp));
                }
            }
            let tmp = unique_sibling_path(bp, "bak");
            if let Err(e) = fs::rename(bp, &tmp) {
                return Err(format!("cannot backup '{}': {}", dst_disp, io_err(&e)));
            }
            saved_old_bp = Some(tmp);
        }
        if let Err(e) = fs::rename(dst, bp) {
            if let Some(ref tmp) = saved_old_bp {
                let _ = fs::rename(tmp, bp);
            }
            return Err(format!("cannot backup '{}': {}", dst_disp, io_err(&e)));
        }
        Ok(Self {
            dst: dst.to_path_buf(),
            bp: bp.to_path_buf(),
            saved_old_bp,
        })
    }

    pub(crate) fn commit(self) {
        let _ = self.finish();
    }

    fn finish(self) -> std::io::Result<()> {
        if let Some(tmp) = self.saved_old_bp {
            // Never recursively delete a backup path (non-empty dirs are rejected in `stage`).
            remove_entry(&tmp)?;
        }
        Ok(())
    }

    pub(crate) fn rollback(self) {
        // Do not delete an unexpected entry or overwrite the last good backup
        // if the destination could not be restored.
        if fs::symlink_metadata(&self.dst).is_err() && fs::rename(&self.bp, &self.dst).is_ok() {
            if let Some(tmp) = self.saved_old_bp {
                let _ = fs::rename(&tmp, &self.bp);
            }
        }
    }
}

// A Windows rename cannot directly replace a read-only file or a directory
// link. Move the entry aside without ever changing permissions on its peers.
pub(crate) fn commit_replace_entry(tmp_new: &Path, dst: &Path) -> std::io::Result<()> {
    let Err(e) = fs::rename(tmp_new, dst) else { return Ok(()) };
    if !path::IS_WIN || is_cross_device_err(&e) || !fs::symlink_metadata(dst)
        .is_ok_and(|m| !m.is_dir() && (m.permissions().readonly() || m.file_type().is_symlink()))
    {
        return Err(e);
    }
    let old = unique_sibling_path(dst, "old");
    fs::rename(dst, &old)?;
    if let Err(err) = fs::rename(tmp_new, dst) {
        let _ = fs::rename(&old, dst);
        return Err(err);
    }
    remove_entry(&old)
}

fn is_cross_device_err(e: &std::io::Error) -> bool {
    if e.kind() == std::io::ErrorKind::CrossesDevices {
        return true;
    }
    #[cfg(windows)]
    if e.raw_os_error() == Some(17) {
        return true;
    }
    #[cfg(unix)]
    if e.raw_os_error() == Some(libc::EXDEV) {
        return true;
    }
    false
}

// A display name is already decoded on Windows. Only Unix needs
// conversion back to the original non-UTF-8 bytes at the OS boundary.
fn join_disk_name(base: &Path, name: &str) -> PathBuf {
    #[cfg(unix)]
    { path::join_raw(base, name) }
    #[cfg(windows)]
    { base.join(name) }
}

// Keep roots intact, including drive roots such as C:\.
fn strip_source_slashes(s: &mut String) -> bool {
    let decoded = path::decode_path(s);
    if Path::new(decoded.as_ref()).parent().is_none() { return false; }
    let count = decoded.chars().rev().take_while(|&c| c == '/' || (path::IS_WIN && c == '\\')).count();
    for _ in 0..count { s.pop(); }
    count != 0
}

fn has_trailing_slash(s: &str) -> bool {
    s.ends_with('/') || (path::IS_WIN && s.ends_with('\\'))
}

fn trailing_dot_component(s: &str) -> Option<&'static str> {
    let dec = path::decode_path(s);
    let dec = if path::drive_relative(&dec) {
        if dec.len() == 2 { return Some("."); }
        &dec[2..]
    } else { &dec };
    let trimmed = dec.trim_end_matches(|c| c == '/' || (path::IS_WIN && c == '\\'));
    let last = trimmed.rsplit(|c| c == '/' || (path::IS_WIN && c == '\\')).next().unwrap_or("");
    match last {
        "." => Some("."),
        ".." => Some(".."),
        _ => None,
    }
}

fn backup_notice(dst_disp: &str, backup: &StagedBackup) -> String {
    let prefix = dst_disp.rfind(|c| c == '/' || (path::IS_WIN && c == '\\'))
        .map_or("", |i| &dst_disp[..=i]);
    let leaf = path::disk_name(backup.bp.file_name().unwrap_or_default());
    format!(" (backup: '{}{}')", prefix, leaf)
}

// The replacement is complete before the old destination or backup is
// touched. A failed rename therefore only needs to undo the backup stage.
fn install_output(tmp: &Path, dst: &Path, dst_disp: &str, backup: Result<Option<StagedBackup>, String>) -> Result<String, String> {
    let result = backup.and_then(|staged| {
        if let Err(e) = commit_replace_entry(tmp, dst) {
            if let Some(sb) = staged {
                sb.rollback();
            }
            return Err(format!("cannot replace '{}': {}", dst_disp, io_err(&e)));
        }
        Ok(staged.map_or_else(String::new, |sb| {
            let notice = backup_notice(dst_disp, &sb);
            sb.commit();
            notice
        }))
    });
    if result.is_err() {
        let _ = remove_entry(tmp);
    }
    result
}

fn stage_backup(
    src: Option<&Path>,
    dst: &Path,
    dst_disp: &str,
    mode: BackupMode,
    suffix: &str,
    sources: &[PathBuf],
    copying: bool,
) -> Result<Option<StagedBackup>, String> {
    if mode == BackupMode::None {
        return Ok(None);
    }
    let bp = compute_backup_path(dst, mode, suffix)?;
    if same_dir_entry(dst, &bp)
        || src.is_some_and(|s| same_dir_entry(s, &bp))
        || backup_conflicts_with_paths(&bp, sources)
        || (copying && same_file_id(dst, &bp, false, false))
    {
        return Err(format!("backing up '{}' might destroy source", dst_disp));
    }
    StagedBackup::stage(dst, &bp, dst_disp).map(Some)
}

fn install_copy(tmp: &Path, src: Option<&Path>, dst: &Path, dst_disp: &str, opts: &CpOpts, sources: &[PathBuf]) -> Result<String, CopyErr> {
    let backup = stage_backup(src, dst, dst_disp, opts.backup, &opts.backup_suffix, sources, true);
    #[cfg(windows)]
    {
        // Renaming the old file can assign its 8.3 spelling to the backup.
        // Never install the new file through that newly created alias.
        if let Ok(Some(sb)) = &backup {
            if same_dir_entry(dst, &sb.bp) {
                let _ = remove_entry(tmp);
                return Err(CopyErr::Msg(format!("cannot create regular file '{}': File exists", dst_disp)));
            }
        } else if opts.backup == BackupMode::None && opts.remove_destination {
            // Renaming onto a DOS alias would turn it into the stored name.
            if let Some((long, short)) = win_entry_names(dst) {
                if !short.is_empty() && dst.file_name().is_some_and(|n| win_case_eq(n, &short)) {
                    return install_output(tmp, &dst.with_file_name(long), dst_disp, backup).map_err(CopyErr::Msg);
                }
            }
        }
    }
    install_output(tmp, dst, dst_disp, backup).map_err(CopyErr::Msg)
}

fn preserve_path_attributes(dst: &Path, meta: &fs::Metadata, opts: &CpOpts) -> std::io::Result<()> {
    if opts.preserve_times {
        set_path_times(dst, meta.accessed().ok(), Some(meta.modified()?), true)?;
    }
    if opts.preserve_mode {
        fs::set_permissions(dst, meta.permissions())?;
    }
    Ok(())
}

#[cfg(unix)]
fn copy_special(dst: &Path, meta: &fs::Metadata, opts: &CpOpts) -> std::io::Result<()> {
    use std::os::unix::{ffi::OsStrExt, fs::{FileTypeExt, MetadataExt, PermissionsExt}};
    let name = std::ffi::CString::new(dst.as_os_str().as_bytes())?;
    let bits = if opts.default_mode && !opts.preserve_mode { 0o666 } else { meta.mode() & 0o777 };
    let mode = bits & !crate::umask::effective();
    // SAFETY: name is a live nul-terminated path. Neither call opens the source.
    let rc = unsafe {
        if meta.file_type().is_fifo() {
            libc::mkfifo(name.as_ptr(), mode as _)
        } else {
            libc::mknod(name.as_ptr(), ((meta.mode() & 0o170000) | mode) as _, meta.rdev() as _)
        }
    };
    if rc != 0 { return Err(std::io::Error::last_os_error()); }
    let result = (|| {
        if !opts.preserve_mode && crate::umask::override_mask().is_some() {
            fs::set_permissions(dst, fs::Permissions::from_mode(mode))?;
        }
        preserve_path_attributes(dst, meta, opts)
    })();
    if result.is_err() { let _ = fs::remove_file(dst); }
    result
}

fn copy_one(src: &Path, dst: &Path, src_disp: &str, dst_disp: &str, opts: &CpOpts, parent: Option<&fs::Metadata>, io: &Io, hlinks: &mut Option<HardlinkMap>, extra_sources: &[PathBuf]) -> Result<(), CopyErr> {
    let top_level = parent.is_none();
    let deref_here = (path::IS_WIN && !opts.moving && top_level && has_trailing_slash(src_disp)) || match opts.deref {
        CpDeref::Always => true,
        CpDeref::CmdLine => top_level,
        CpDeref::Never | CpDeref::Default => false,
    };
    let smeta = if deref_here {
        fs::metadata(src)
    } else {
        fs::symlink_metadata(src)
    }
    .map_err(|e| copy_io_err("cannot stat", src_disp, &e))?;

    let mut notice = String::new();
    // A no-follow copy uses the same update, prompt, backup and hard-link
    // policy as other files, but both timestamps describe directory entries.
    let copy_symlink = smeta.is_symlink() && !deref_here && opts.symbolic_link_cwd.is_none();
    if smeta.is_dir() {
        if !opts.recursive {
            return Err(CopyErr::Msg(format!("-r not specified; omitting directory '{}'", src_disp)));
        }
        // A correspondingly named symlink/junction is not a directory
        // to merge into. Check even if the source directory is empty.
        match fs::symlink_metadata(dst) {
            Ok(dm) if dm.is_dir() => {}
            Ok(_) => return Err(CopyErr::Msg(format!("cannot overwrite non-directory '{}' with directory '{}'", dst_disp, src_disp))),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                fs::create_dir(dst).map_err(|e| copy_io_err("cannot create directory", dst_disp, &e))?;
                crate::umask::fix_new_path(dst, true);
                if opts.verbose {
                    io.outf(format_args!("'{}' -> '{}'\n", src_disp, dst_disp));
                }
            }
            Err(e) => return Err(copy_io_err("cannot stat", dst_disp, &e)),
        }
        // Keep the mount-point directory, but do not descend across devices.
        #[cfg(unix)]
        if opts.one_file_system {
            use std::os::unix::fs::MetadataExt;
            if parent.is_some_and(|p| p.dev() != smeta.dev()) {
                return preserve_path_attributes(dst, &smeta, opts)
                    .map_err(|e| copy_io_err("preserving attributes for", dst_disp, &e));
            }
        }
        // following symlinks (-L, and cp's default here): a link back to an ancestor would copy
        // for ever (GNU: "cannot copy cyclic symbolic link")
        let canon = fs::canonicalize(src).ok();
        if let Some(c) = &canon {
            if CP_ANCESTORS.with(|a| a.borrow().contains(c)) {
                return Err(CopyErr::Msg(format!("cannot copy cyclic symbolic link '{}'", src_disp)));
            }
        }
        // read the whole directory and close it before going down (one open directory per
        // level ran out of descriptors on deep trees)
        let names: Vec<std::ffi::OsString> = fs::read_dir(src)
            .map_err(|e| CopyErr::Msg(io_err(&e)))?
            .map(|e| e.map(|e| e.file_name()))
            .collect::<std::io::Result<_>>()
            .map_err(|e| CopyErr::Msg(io_err(&e)))?;
        if let Some(c) = &canon {
            CP_ANCESTORS.with(|a| a.borrow_mut().push(c.clone()));
        }
        let mut r = Ok(());
        for fname in names {
            let fstr = path::disk_name(&fname);
            let sp_child = path::win_verbatim_if_trailing(src.join(&fname));
            let dp_child = path::win_verbatim_if_trailing(dst.join(&fname));
            if let Err(err) = copy_one(&sp_child, &dp_child, &join_disp(src_disp, &fstr), &join_disp(dst_disp, &fstr), opts, Some(&smeta), io, hlinks, extra_sources) {
                if opts.moving {
                    r = Err(err);
                    break;
                }
                if let CopyErr::Msg(msg) = err {
                    crate::applets::err_msg(io, "cp", &msg);
                }
                r = Err(CopyErr::SilentFail);
            }
        }
        if canon.is_some() {
            CP_ANCESTORS.with(|a| a.borrow_mut().pop());
        }
        if opts.moving && r.is_err() {
            return r;
        }
        // Creating children changes the parent mtime. Restore it last.
        preserve_path_attributes(dst, &smeta, opts).map_err(|e| copy_io_err("preserving attributes for", dst_disp, &e))?;
        return r;
    }

    let mut replace = opts.remove_destination || opts.backup != BackupMode::None;
    let mut existed = false;
    let dest_meta = fs::symlink_metadata(dst).ok();
    let src_id = if hlinks.is_some() || dest_meta.is_some() {
        file_id_nlink(src, deref_here)
    } else { None };
    let key = src_id.filter(|&(_, _, n)| hlinks.is_some() && (n > 1 || deref_here))
        .map(|(dev, ino, _)| (dev, ino));
    let first = key.and_then(|key| hlinks.as_ref()?.get(&key)).map(PathBuf::as_path);
    if let Some(dm) = dest_meta {
        existed = true;
        // Replacing or backing up an entry must also work for dangling links.
        let follow_dst = !replace && !copy_symlink && opts.symbolic_link_cwd.is_none();
        let follow = dm.file_type().is_symlink() && follow_dst;
        if opts.symbolic_link_cwd.is_some() && same_dir_entry(src, dst) {
            return Err(CopyErr::Msg(same_file_msg(src_disp, dst_disp)));
        }
        let target = if follow {
            fs::metadata(dst).map_err(|_| CopyErr::Msg(format!("not writing through dangling symlink '{}'", dst_disp)))?
        } else {
            dm
        };
        if let (Some((sd, si, _)), Some((dd, di, links))) = (src_id, file_id_nlink(dst, follow_dst)) {
            if (sd, si) == (dd, di) && opts.hard_link {
                return Ok(());
            }
            if (sd, si) == (dd, di) && (copy_symlink || !replace || same_dir_entry(src, dst)) {
                return Err(CopyErr::Msg(same_file_msg(src_disp, dst_disp)));
            }
            // With -P the link inode differs from its referent. Replacing
            // that referent could leave only a self-link, even with -uT.
            if copy_symlink && !target.is_symlink() && opts.backup == BackupMode::None
                && file_id_nlink(src, true).is_some_and(|(d, i, _)| (d, i) == (dd, di))
            {
                if opts.hard_link || opts.inter == CpInter::No || opts.upd == CpUpd::None { return Ok(()); }
                return Err(CopyErr::Msg(same_file_msg(src_disp, dst_disp)));
            }
            // Archive copies must not alter a snapshot or a later source
            // through a hard link on the destination side.
            replace |= opts.preserve_links && links > 1;
        }
        if opts.inter == CpInter::No || opts.upd == CpUpd::None {
            return Ok(());
        }
        if opts.upd == CpUpd::NoneFail {
            return Err(CopyErr::Msg(format!("not replacing '{}'", dst_disp)));
        }
        if opts.upd == CpUpd::Older && first.is_none() {
            let st = smeta.modified().map_err(|e| copy_io_err("cannot stat", src_disp, &e))?;
            let dt = target.modified().map_err(|e| copy_io_err("cannot stat", dst_disp, &e))?;
            if st <= dt {
                // The first output represents the whole source link group,
                // even when -u kept an existing destination.
                if !target.is_dir() {
                    if let (Some(map), Some(key)) = (hlinks, key) {
                        map.insert(key, dst.to_path_buf());
                    }
                }
                return Ok(());
            }
        }
        if opts.inter == CpInter::Ask && !confirm_prompt(io, format_args!("cp: overwrite '{}'? ", dst_disp)) {
            return Err(CopyErr::SilentFail);
        }
        if target.is_dir() {
            return Err(CopyErr::Msg(format!("cannot overwrite directory '{}' with non-directory", dst_disp)));
        }
    }
    // NTFS cannot hard-link a directory reparse point. Keep copying the
    // junction in that case, while Unix -Pl links the symlink inode itself.
    let direct_link = opts.hard_link && !(path::IS_WIN && copy_symlink);
    if let Some(cwd) = opts.symbolic_link_cwd {
        // Preserve the spelling of the source operand (including "./").
        // A relative target would resolve against the link's parent.
        let (_, native) = ln_symlink_target_w(src_disp, cwd, dst, false, path::IS_WIN);
        let target = join_disk_name(Path::new(""), &native);
        if target.is_relative() && !dst.parent().is_some_and(|p| p == cwd || same_file_id(p, cwd, true, true)) {
            return Err(CopyErr::Msg(format!("{}: can make relative symbolic links only in current directory", dst_disp)));
        }
        if existed && !replace && !opts.force {
            return Err(CopyErr::Msg(format!("cannot create symbolic link '{}' to '{}': File exists", dst_disp, src_disp)));
        }
        let tmp = existed.then(|| unique_sibling_path(dst, "cp"));
        make_symlink(&target, tmp.as_deref().unwrap_or(dst))
            .map_err(|e| copy_io_err("cannot create symbolic link", dst_disp, &e))?;
        if let Some(tmp) = tmp {
            notice = install_copy(&tmp, Some(src), dst, dst_disp, opts, extra_sources)?;
        }
    } else if let Some(link_src) = first.or_else(|| direct_link.then_some(src)) {
        if existed && first.is_none() && !copy_symlink && !replace && !opts.force {
            return Err(CopyErr::Msg(format!("cannot create hard link '{}': File exists", dst_disp)));
        }
        // Retrying cp -lb after the link was installed must leave the old
        // backup alone. Rotating dst again would alias it to the source.
        if !existed || (!opts.hard_link && opts.backup != BackupMode::None) || !same_file_id(link_src, dst, false, false) {
            let tmp = existed.then(|| unique_sibling_path(dst, "cp"));
            // std::fs::hard_link links the symlink itself on Unix. Only
            // dereference a direct operand, never a prior archive output.
            let resolved;
            let link_src = if first.is_none() && deref_here && link_src.is_symlink() {
                resolved = fs::canonicalize(link_src).map_err(|e| copy_io_err("cannot stat", src_disp, &e))?;
                &resolved
            } else { link_src };
            fs::hard_link(link_src, tmp.as_deref().unwrap_or(dst))
                .map_err(|e| copy_io_err("cannot create hard link", dst_disp, &e))?;
            if let Some(tmp) = tmp {
                notice = install_copy(&tmp, Some(src), dst, dst_disp, opts, extra_sources)?;
            }
        }
    } else if copy_symlink {
        let tmp = existed.then(|| unique_sibling_path(dst, "cp"));
        let link = tmp.as_deref().unwrap_or(dst);
        copy_link(src, link, &smeta)
            .map_err(|e| copy_io_err("cannot copy symbolic link", src_disp, &e))?;
        if opts.preserve_times {
            let result = smeta.modified().and_then(|mtime| {
                set_path_times(link, smeta.accessed().ok(), Some(mtime), true)
            });
            if let Err(e) = result {
                let _ = remove_entry(link);
                return Err(copy_io_err("preserving times for", dst_disp, &e));
            }
        }
        if let Some(tmp) = tmp {
            notice = install_copy(&tmp, Some(src), dst, dst_disp, opts, extra_sources)?;
        }
    } else if cfg!(unix) && opts.recursive && !smeta.is_file() {
        #[cfg(unix)]
        {
            let tmp = existed.then(|| unique_sibling_path(dst, "cp"));
            copy_special(tmp.as_deref().unwrap_or(dst), &smeta, opts)
                .map_err(|e| copy_io_err("cannot create special file", dst_disp, &e))?;
            if let Some(tmp) = tmp {
                notice = install_copy(&tmp, Some(src), dst, dst_disp, opts, extra_sources)?;
            }
        }
    } else if opts.attributes_only {
        notice = write_copy(None, Some((src, &smeta)), dst, dst_disp, opts, existed, replace, extra_sources)?;
    } else {
        let rf = File::open(src).map_err(|e| copy_io_err("cannot open", src_disp, &e))?;
        notice = write_copy(Some(&rf), Some((src, &smeta)), dst, dst_disp, opts, existed, replace, extra_sources)?;
    }
    if let (Some(map), Some(key)) = (hlinks, key) {
        map.entry(key).or_insert_with(|| dst.to_path_buf());
    }
    if opts.verbose {
        io.outf(format_args!("'{}' -> '{}'{}\n", src_disp, dst_disp, notice));
    }
    Ok(())
}

fn cp_src_dev_fd(s: &str) -> Option<usize> {
    match s {
        "/dev/stdin" => Some(0),
        _ => s
            .strip_prefix("/dev/fd/")
            .or_else(|| s.strip_prefix("/proc/self/fd/"))
            .and_then(|n| n.parse::<usize>().ok())
            .filter(|&n| n == 0 || n >= 3),
    }
}

fn cp_dst_dev_fd(s: &str) -> Option<usize> {
    match s {
        "/dev/stdout" => Some(1),
        "/dev/stderr" => Some(2),
        _ => s
            .strip_prefix("/dev/fd/")
            .or_else(|| s.strip_prefix("/proc/self/fd/"))
            .and_then(|n| n.parse::<usize>().ok())
            .filter(|&n| n >= 1),
    }
}

fn copy_reader_to_fd(mut rf: impl Read, dst_fd: usize, src_disp: &str, dst_disp: &str, opts: &CpOpts, io: &Io) -> Result<(), CopyErr> {
    if io.get_fd(dst_fd).is_none() {
        return Err(CopyErr::Msg(format!("cannot create regular file '{}': Bad file descriptor", dst_disp)));
    }
    let mut buf = [0u8; 64 * 1024];
    while !opts.attributes_only {
        match rf.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                if !io.write(dst_fd, &buf[..n]) {
                    return Err(CopyErr::Msg(format!("error writing '{}': Broken pipe", dst_disp)));
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(copy_io_err("error reading", src_disp, &e)),
        }
    }
    if opts.verbose {
        io.outf(format_args!("'{}' -> '{}'\n", src_disp, dst_disp));
    }
    Ok(())
}

fn copy_fd_to_fd(src_fd: usize, dst_fd: usize, src_disp: &str, dst_disp: &str, opts: &CpOpts, io: &Io) -> Result<(), CopyErr> {
    let Some(rf) = io.get_fd(src_fd).map(|f| f.as_ref()) else {
        return Err(CopyErr::Msg(format!("cannot open '{}' for reading: Bad file descriptor", src_disp)));
    };
    copy_reader_to_fd(rf, dst_fd, src_disp, dst_disp, opts, io)
}

fn copy_file_to_fd(src: &Path, dst_fd: usize, src_disp: &str, dst_disp: &str, opts: &CpOpts, top_deref: bool, io: &Io) -> Result<(), CopyErr> {
    let smeta = if top_deref {
        fs::metadata(src)
    } else {
        fs::symlink_metadata(src)
    }
    .map_err(|e| copy_io_err("cannot stat", src_disp, &e))?;
    if smeta.is_dir() {
        if !opts.recursive {
            return Err(CopyErr::Msg(format!("-r not specified; omitting directory '{}'", src_disp)));
        }
        return Err(CopyErr::Msg(format!("cannot overwrite non-directory '{}' with directory '{}'", dst_disp, src_disp)));
    }
    #[cfg(unix)]
    if opts.recursive && !smeta.is_file() {
        return Err(CopyErr::Msg(format!("cannot recreate special file at '{}'", dst_disp)));
    }
    let rf = File::open(src).map_err(|e| copy_io_err("cannot open", src_disp, &e))?;
    copy_reader_to_fd(rf, dst_fd, src_disp, dst_disp, opts, io)
}

#[cfg(windows)]
#[link(name = "kernel32")]
extern "system" {
    fn DeviceIoControl(file: *mut std::ffi::c_void, code: u32, input: *const std::ffi::c_void, input_size: u32,
        output: *mut std::ffi::c_void, output_size: u32, bytes: *mut u32, overlapped: *mut std::ffi::c_void) -> i32;
}

fn copy_sparse(mut input: &File, output: &mut File) -> std::io::Result<()> {
    use std::io::{Seek, SeekFrom, Write};
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use std::ptr::{null, null_mut};
        const FSCTL_SET_SPARSE: u32 = 0x900c4;
        // Filesystems without sparse support still zero-fill gaps on write.
        unsafe {
            DeviceIoControl(output.as_raw_handle(), FSCTL_SET_SPARSE, null(), 0,
                null_mut(), 0, &mut 0, null_mut());
        }
    }
    let mut buf = vec![0; 128 * 1024];
    let mut len = 0;
    let mut hole = 0;
    loop {
        let n = input.read(&mut buf)?;
        if n == 0 { break; }
        len += n as u64;
        for block in buf[..n].chunks(4096) {
            if block.iter().all(|&b| b == 0) {
                hole += block.len() as i64;
            } else {
                if hole > 0 {
                    output.seek(SeekFrom::Current(hole))?;
                    hole = 0;
                }
                output.write_all(block)?;
            }
        }
    }
    // Seeking alone does not extend the file for a trailing hole.
    output.set_len(len)
}

fn clone_file(input: &File, output: &File) -> std::io::Result<()> {
    #[cfg(target_os = "linux")]
    {
        use std::os::fd::AsRawFd;
        // FICLONE takes two live descriptors and no user-space pointers.
        if unsafe { libc::ioctl(output.as_raw_fd(), libc::FICLONE, input.as_raw_fd()) } != 0 {
            return Err(std::io::Error::last_os_error());
        }
        output.set_len(input.metadata()?.len())
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (input, output);
        Err(std::io::ErrorKind::Unsupported.into())
    }
}

// CopyFileW both transfers the source mtime and can delete the destination
// on I/O error. Open explicitly: -f retries only an unsuccessful open, never
// a read or write error. Ordinary writable destinations retain their inode.
fn write_copy(
    rf: Option<&File>,
    src: Option<(&Path, &fs::Metadata)>,
    dst: &Path,
    dst_disp: &str,
    opts: &CpOpts,
    existed: bool,
    replace: bool,
    sources: &[PathBuf],
) -> Result<String, CopyErr> {
    let open_err = |e| copy_io_err("cannot create regular file", dst_disp, &e);
    let mut existing = None;
    if existed && !replace {
        match OpenOptions::new().write(true).open(dst) {
            Ok(f) => {
                if !opts.attributes_only && f.metadata().map_err(open_err)?.is_file() {
                    if let Some(input) = rf {
                        if src.is_some() || input.metadata().is_ok_and(|m| m.is_file()) {
                            let (sd, si, _) = handle_id(input).map_err(open_err)?;
                            let (dd, di, links) = handle_id(&f).map_err(open_err)?;
                            if (sd, si) == (dd, di) || (opts.preserve_links && links > 1) {
                                return Err(CopyErr::Msg(format!("refusing to truncate linked file '{}'", dst_disp)));
                            }
                        }
                    }
                    // A failed mandatory clone must leave existing data intact.
                    if !opts.reflink { f.set_len(0).map_err(open_err)?; }
                }
                existing = Some(f);
            }
            Err(e) if !opts.force => return Err(open_err(e)),
            Err(_) => {}
        }
    }
    let fresh = existing.is_none();
    let tmp = (fresh && existed).then(|| unique_sibling_path(dst, "cp"));
    let mut wf = match existing {
        Some(f) => f,
        None => {
            let mut oo = OpenOptions::new();
            oo.write(true).create_new(true);
            #[cfg(unix)]
            if let Some((_, meta)) = src {
                use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
                if !opts.default_mode || opts.preserve_mode { oo.mode(meta.permissions().mode() & 0o777); }
            }
            let f = oo.open(tmp.as_deref().unwrap_or(dst)).map_err(open_err)?;
            if src.is_none() {
                crate::umask::fix_new_file(&f);
            }
            f
        }
    };
    let result = (|| -> std::io::Result<()> {
        if let Some(mut input) = rf.filter(|_| !opts.attributes_only) {
            if opts.reflink {
                clone_file(input, &wf)?;
            } else if opts.sparse && wf.metadata()?.is_file() {
                copy_sparse(input, &mut wf)?;
            } else if path::IS_WIN && src.is_some_and(|(_, m)| m.len() > 8192) {
                let mut buffered = std::io::BufReader::with_capacity(128 * 1024, input);
                std::io::copy(&mut buffered, &mut wf)?;
            } else {
                std::io::copy(&mut input, &mut wf)?;
            }
        }
        if let Some((_, meta)) = src {
            if opts.preserve_times {
                let mut times = fs::FileTimes::new().set_modified(meta.modified()?);
                if let Ok(atime) = meta.accessed() {
                    times = times.set_accessed(atime);
                }
                wf.set_times(times)?;
            }
            if opts.preserve_mode || (path::IS_WIN && fresh && meta.permissions().readonly()) {
                wf.set_permissions(meta.permissions())?;
            }
            #[cfg(unix)]
            if fresh && !opts.preserve_mode && crate::umask::override_mask().is_some() {
                use std::os::unix::fs::PermissionsExt;
                let bits = if opts.default_mode { 0o666 } else { meta.permissions().mode() & 0o777 };
                let mode = bits & !crate::umask::effective();
                wf.set_permissions(fs::Permissions::from_mode(mode))?;
            }
        }
        Ok(())
    })();
    drop(wf);
    if let Err(e) = result {
        if let Some(tmp) = tmp {
            let _ = fs::remove_file(tmp);
        } else if fresh && opts.reflink {
            let _ = fs::remove_file(dst);
        }
        return Err(copy_io_err(if opts.reflink { "failed to clone to" } else { "error copying to" }, dst_disp, &e));
    }
    if let Some(tmp) = tmp {
        return install_copy(&tmp, src.map(|(path, _)| path), dst, dst_disp, opts, sources);
    }
    Ok(String::new())
}

fn copy_reader_to_file(rf: Option<&File>, dst: &Path, src_disp: &str, dst_disp: &str, opts: &CpOpts, io: &Io, sources: &[PathBuf]) -> Result<(), CopyErr> {
    let mut replace = opts.remove_destination || opts.backup != BackupMode::None;
    let mut existed = false;
    if let Ok(dm) = fs::symlink_metadata(dst) {
        existed = true;
        if opts.inter == CpInter::No || opts.upd == CpUpd::None {
            return Ok(());
        }
        if opts.upd == CpUpd::NoneFail {
            return Err(CopyErr::Msg(format!("not replacing '{}'", dst_disp)));
        }
        if opts.inter == CpInter::Ask && !confirm_prompt(io, format_args!("cp: overwrite '{}'? ", dst_disp)) {
            return Err(CopyErr::SilentFail);
        }
        if dm.is_dir() || (!replace && dm.is_symlink() && dst.is_dir()) {
            return Err(CopyErr::Msg(format!("cannot overwrite directory '{}' with non-directory", dst_disp)));
        }
        if !replace && dm.is_symlink() && fs::metadata(dst).is_err() {
            return Err(CopyErr::Msg(format!("not writing through dangling symlink '{}'", dst_disp)));
        }
        replace |= opts.preserve_links && file_id_nlink(dst, true).is_some_and(|id| id.2 > 1);
    }
    let notice = write_copy(rf, None, dst, dst_disp, opts, existed, replace, sources)?;
    if opts.verbose {
        io.outf(format_args!("'{}' -> '{}'{}\n", src_disp, dst_disp, notice));
    }
    Ok(())
}

fn copy_fd_to_file(src_fd: usize, dst: &Path, src_disp: &str, dst_disp: &str, opts: &CpOpts, io: &Io, sources: &[PathBuf]) -> Result<(), CopyErr> {
    let Some(rf) = io.get_fd(src_fd).map(|f| f.as_ref()) else {
        return Err(CopyErr::Msg(format!("cannot open '{}' for reading: Bad file descriptor", src_disp)));
    };
    copy_reader_to_file(Some(rf), dst, src_disp, dst_disp, opts, io, sources)
}

fn parse_backup_env(backup_ctx: Option<&str>) -> (Option<String>, Option<String>) {
    match backup_ctx {
        Some(ctx) => {
            let (vc, suf) = ctx.split_once('\0').unwrap_or((ctx, ""));
            (
                (!vc.is_empty()).then(|| vc.to_string()),
                (!suf.is_empty()).then(|| suf.to_string()),
            )
        }
        None => (
            std::env::var("VERSION_CONTROL").ok().filter(|s| !s.is_empty()),
            std::env::var("SIMPLE_BACKUP_SUFFIX").ok().filter(|s| !s.is_empty()),
        ),
    }
}

#[derive(Default)]
struct TransferOpts {
    target: Option<String>,
    backup: Option<Option<BackupMode>>,
    suffix: Option<String>,
}

impl TransferOpts {
    fn wants_backup(&self) -> bool {
        self.backup.is_some() || self.suffix.is_some()
    }

    fn finish(self, cmd: &str, ctx: Option<&str>, io: &Io) -> Option<(BackupMode, String)> {
        if !self.wants_backup() {
            return Some((BackupMode::None, String::new()));
        }
        let (env_vc, env_suf) = parse_backup_env(ctx);
        let mode = match (self.backup, env_vc) {
            (Some(Some(mode)), _) => mode,
            (_, None) => BackupMode::Existing,
            (_, Some(v)) => match parse_backup_mode(&v) {
                Some(mode) => mode,
                None => {
                    crate::applets::err_arg_for(io, cmd, &v, "$VERSION_CONTROL");
                    return None;
                }
            },
        };
        Some((mode, self.suffix.or(env_suf).unwrap_or_default()))
    }

    fn parse(&mut self, cmd: &str, opt: &str, attached: Option<&str>, args: &[String], i: &mut usize, io: &Io) -> bool {
        let (name, value) = opt.split_once('=').map_or((opt, attached), |(n, v)| (n, Some(v)));
        if name == "--backup" {
            self.backup = Some(match value {
                None => None,
                Some(v) => {
                    let Some(mode) = parse_backup_mode(v) else {
                        crate::applets::err_arg_for(io, cmd, v, name);
                        return false;
                    };
                    Some(mode)
                }
            });
            return true;
        }
        let target = match name {
            "-t" | "--target-directory" => true,
            "-S" | "--suffix" => false,
            _ => {
                crate::applets::err_unrec_opt(io, cmd, opt);
                return false;
            }
        };
        let Some(v) = value.or_else(|| { *i += 1; args.get(*i).map(String::as_str) }) else {
            crate::applets::err_opt_arg(io, cmd, name);
            return false;
        };
        if target {
            if self.target.is_some() {
                io.errf(format_args!("{}: multiple target directories specified\n", cmd));
                return false;
            }
            self.target = Some(v.into());
        } else {
            self.suffix = Some(v.into());
        }
        true
    }
}

#[inline(never)]
pub fn cp_with_ctx(args: &[String], io: &Io, cwd: &Path, backup_ctx: Option<&str>) -> i32 {
    let mut transfer = TransferOpts::default();
    let mut opts = CpOpts {
        moving: false, one_file_system: false, sparse: false, reflink: false,
        recursive: false, force: false, remove_destination: false, inter: CpInter::Default, upd: CpUpd::All,
        preserve_mode: false, default_mode: false, preserve_times: false, preserve_links: false, hard_link: false, symbolic_link_cwd: None, attributes_only: false,
        verbose: false, deref: CpDeref::Default,
        backup: BackupMode::None,
        backup_suffix: String::new(),
    };
    let mut no_target_dir = false;
    let mut parents = false;
    let mut strip_slashes = false;
    let mut ops = Vec::new();
    let mut done = false;
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        if !done && a == "--" {
            done = true;
        } else if !done && a.starts_with('-') && a.len() > 1 {
            if a == "--recursive" { opts.recursive = true; }
            else if a == "--archive" {
                opts.recursive = true;
                opts.preserve_mode = true;
                opts.preserve_times = true;
                opts.preserve_links = true;
                opts.deref = CpDeref::Never;
            }
            else if a == "--force" { opts.force = true; }
            else if a == "--link" { opts.hard_link = true; }
            else if a == "--symbolic-link" { opts.symbolic_link_cwd = Some(cwd); }
            // SELinux contexts are unsupported on this build.
            else if a == "--context" || a.starts_with("--context=") {}
            else if a == "--attributes-only" { opts.attributes_only = true; }
            else if a == "--strip-trailing-slashes" { strip_slashes = true; }
            else if a == "--remove-destination" { opts.remove_destination = true; }
            else if a == "--no-clobber" { opts.inter = CpInter::No; }
            else if a == "--interactive" { opts.inter = CpInter::Ask; }
            else if a == "--preserve" {
                opts.preserve_mode = true;
                opts.preserve_times = true;
            } else if let Some(list) = a.strip_prefix("--preserve=").or_else(|| a.strip_prefix("--no-preserve=")) {
                let preserve = !a.starts_with("--no-");
                for item in list.split(',') {
                    if matches!(item, "mode" | "all") { opts.default_mode = !preserve; }
                    match item {
                        "mode" => opts.preserve_mode = preserve,
                        "timestamps" => opts.preserve_times = preserve,
                        "links" => opts.preserve_links = preserve,
                        "ownership" | "context" | "xattr" => {}
                        "all" => {
                            opts.preserve_mode = preserve;
                            opts.preserve_times = preserve;
                            opts.preserve_links = preserve;
                        }
                        _ => {
                            crate::applets::err_arg_for(io, "cp", item, if preserve { "--preserve" } else { "--no-preserve" });
                            return 1;
                        }
                    }
                }
            }
            else if a == "--update" { opts.upd = CpUpd::Older; }
            else if let Some(u) = a.strip_prefix("--update=") {
                match u {
                    "older" => opts.upd = CpUpd::Older,
                    "none" => opts.upd = CpUpd::None,
                    "none-fail" => opts.upd = CpUpd::NoneFail,
                    "all" => opts.upd = CpUpd::All,
                    _ => {
                        crate::applets::err_arg_for(io, "cp", &(u), "--update");
                        return 1;
                    }
                }
            }
            else if a == "--verbose" { opts.verbose = true; }
            else if a == "--dereference" { opts.deref = CpDeref::Always; }
            else if a == "--no-dereference" { opts.deref = CpDeref::Never; }
            else if a == "--no-target-directory" { no_target_dir = true; }
            else if a == "--parents" { parents = true; }
            else if a == "--one-file-system" { opts.one_file_system = true; }
            else if a == "--reflink" { opts.reflink = true; }
            else if a.starts_with("--reflink=") || a == "--sparse" || a.starts_with("--sparse=") {
                let (opt, value) = if let Some(pair) = a.split_once('=') { pair } else {
                    i += 1;
                    let Some(v) = args.get(i) else { crate::applets::err_opt_arg(io, "cp", a); return 1; };
                    (a, v.as_str())
                };
                if !matches!(value, "always" | "auto" | "never") {
                    crate::applets::err_arg_for(io, "cp", value, opt);
                    return 1;
                }
                if opt == "--sparse" { opts.sparse = value == "always"; }
                else { opts.reflink = value == "always"; }
            }
            else if !a.starts_with("--") {
                let bs = a.as_bytes();
                let mut k = 1;
                while k < bs.len() {
                    match bs[k] {
                        b'r' | b'R' => opts.recursive = true,
                        b'x' => opts.one_file_system = true,
                        b'a' => {
                            opts.recursive = true;
                            opts.preserve_mode = true;
                            opts.preserve_times = true;
                            opts.preserve_links = true;
                            opts.deref = CpDeref::Never;
                        }
                        b'd' => { opts.deref = CpDeref::Never; opts.preserve_links = true; }
                        b'P' => { opts.deref = CpDeref::Never; }
                        b'H' => { opts.deref = CpDeref::CmdLine; }
                        b'L' => { opts.deref = CpDeref::Always; }
                        b'f' => opts.force = true,
                        b'Z' => {}
                        b'l' => opts.hard_link = true,
                        b's' => opts.symbolic_link_cwd = Some(cwd),
                        b'n' => { opts.inter = CpInter::No; }
                        b'p' => { opts.preserve_mode = true; opts.preserve_times = true; }
                        b'u' => opts.upd = CpUpd::Older,
                        b'v' => opts.verbose = true,
                        b'T' => no_target_dir = true,
                        b'i' => { opts.inter = CpInter::Ask; }
                        b'b' => { transfer.backup = Some(None); }
                        b'S' | b't' => {
                            let opt = if bs[k] == b't' { "-t" } else { "-S" };
                            let v = (k + 1 < bs.len()).then(|| &a[k + 1..]);
                            if !transfer.parse("cp", opt, v, args, &mut i, io) {
                                return 1;
                            }
                            break;
                        }
                        c => {
                            crate::applets::err_invalid_opt(io, "cp", c as char);
                            return 1;
                        }
                    }
                    k += 1;
                }
            } else if !transfer.parse("cp", a, None, args, &mut i, io) {
                return 1;
            }
        } else {
            ops.push(a.to_string());
        }
        i += 1;
    }

    let target_dir = transfer.target.take();
    let symbolic = opts.symbolic_link_cwd.is_some();
    if symbolic && opts.hard_link {
        io.err("cp: cannot make both hard and symbolic links\n");
        return 1;
    }
    if opts.attributes_only && opts.hard_link {
        io.err("cp: cannot combine --attributes-only and --link\n");
        return 1;
    }
    if strip_slashes {
        let n = ops.len().saturating_sub(usize::from(target_dir.is_none()));
        for s in &mut ops[..n] {
            let original = s.clone();
            if strip_source_slashes(s) {
                let source = path::resolve(cwd, s);
                if !source.is_dir() && fs::symlink_metadata(&source).is_ok() {
                    io.errf(format_args!("cp: cannot stat '{}': Not a directory\n", original));
                    return 1;
                }
            }
        }
    }
    if transfer.wants_backup() && (opts.inter == CpInter::No || matches!(opts.upd, CpUpd::None | CpUpd::NoneFail)) {
        io.err("cp: cannot combine --backup with no-clobber\n");
        return 1;
    }
    let Some((mode, suffix)) = transfer.finish("cp", backup_ctx, io) else { return 1 };
    opts.backup = mode;
    opts.backup_suffix = suffix;
    if opts.deref == CpDeref::Default {
        opts.deref = if opts.recursive { CpDeref::Never } else { CpDeref::Always };
    }
    if no_target_dir && target_dir.is_some() {
        io.err("cp: cannot combine --target-directory (-t) and --no-target-directory (-T)\n");
        return 1;
    }
    let (sources, dst_str, into_dir) = if let Some(td) = target_dir {
        if ops.is_empty() {
            io.err("cp: missing file operand\n");
            return 1;
        }
        (ops, td, true)
    } else {
        if ops.len() < 2 {
            io.err("cp: missing destination file operand\n");
            return 1;
        }
        if no_target_dir && ops.len() > 2 {
            crate::applets::err_extra(io, "cp", &(ops[2]));
            return 1;
        }
        let dst = ops.pop().unwrap();
        let dst_p = path::resolve(cwd, &dst);
        let into = !no_target_dir && (ops.len() > 1 || dst_p.is_dir());
        (ops, dst, into)
    };

    let dst_base = path::resolve(cwd, &dst_str);
    if dst_base.as_os_str().is_empty() {
        io.err("cp: empty destination name\n");
        return 1;
    }
    if parents && !dst_base.is_dir() {
        io.err("cp: with --parents, the destination must be a directory\n");
        return 1;
    }
    if into_dir && !dst_base.is_dir() {
        io.errf(format_args!("cp: target '{}' is not a directory\n", dst_str));
        return 1;
    }
    let mut st = 0;
    // With -l every operand links directly to its source. Reusing a prior
    // output here would also bypass the EEXIST check on the last old link.
    let mut hlinks = if opts.preserve_links && !opts.hard_link && !symbolic { Some(HardlinkMap::default()) } else { None };
    let top_deref = matches!(opts.deref, CpDeref::Always | CpDeref::CmdLine);
    let dst_dev_fd = if into_dir || symbolic { None } else { cp_dst_dev_fd(&dst_str) };
    let track = sources.len() > 1 && opts.inter != CpInter::No && opts.upd != CpUpd::None;
    let mut outputs = Outputs::new(cwd, &sources);
    'sources: for (src_idx, s) in sources.into_iter().enumerate() {
        let resolved_sources = &outputs.protected;
        let src_dev_fd = if symbolic { None } else { cp_src_dev_fd(&s) };
        let sp = resolved_sources[src_idx].clone();
        let mut parent_depth = 0;
        let (dp, dst_disp) = if parents {
            #[cfg(windows)]
            let s_dec = path::decode_path(&s);
            #[cfg(unix)]
            let s_dec = &s;
            let trimmed = s_dec.trim_end_matches(|c| c == '/' || (path::IS_WIN && c == '\\'));
            let rel = trimmed.trim_start_matches(|c| c == '/' || (path::IS_WIN && c == '\\'));
            let rel_clean = if path::IS_WIN && rel.len() >= 2 && rel.as_bytes()[1] == b':' {
                rel[2..].trim_start_matches(|c| c == '/' || c == '\\')
            } else {
                rel
            };
            let mut rel_path = PathBuf::new();
            for part in join_disk_name(Path::new(""), rel_clean).components() {
                match part {
                    // A drive prefix nested in a Windows path must never
                    // replace the root when pushed as a standalone component.
                    Component::Normal(name) if Path::new(name).file_name() == Some(name) => rel_path.push(name),
                    Component::CurDir => {}
                    Component::ParentDir if rel_path.pop() => {}
                    _ => {
                        io.errf(format_args!("cp: refusing parent traversal in '{}'\n", s));
                        st = 1;
                        continue 'sources;
                    }
                }
            }
            let target_p = path::win_verbatim_if_trailing(dst_base.join(&rel_path));
            // Verify source exists before creating parent directories in destination.
            let src_exists = src_dev_fd.is_some()
                || if top_deref { fs::metadata(&sp).is_ok() } else { fs::symlink_metadata(&sp).is_ok() };
            if src_exists {
                if let Some(parent) = rel_path.parent() {
                    let mut dir = dst_base.clone();
                    for part in parent.components() {
                        let Component::Normal(name) = part else { continue };
                        dir = path::win_verbatim_if_trailing(dir.join(name));
                        if let Err(e) = fs::create_dir(&dir) {
                            if e.kind() != std::io::ErrorKind::AlreadyExists
                                || !fs::symlink_metadata(&dir).is_ok_and(|m| m.is_dir())
                            {
                                crate::applets::err_io(io, "cp", &path::disk_name(dir.as_os_str()), &e);
                                st = 1;
                                continue 'sources;
                            }
                        } else {
                            crate::umask::fix_new_path(&dir, true);
                            // Restore attributes on the newly created suffix
                            // of this path only, once per parent directory.
                            parent_depth += 1;
                        }
                    }
                }
            }
            (target_p, join_disp(&dst_str, rel_clean))
        } else if into_dir {
            if src_dev_fd.is_some() || s == "/dev/null" {
                let name = s.rsplit('/').next().unwrap_or(&s);
                (dst_base.join(name), join_disp(&dst_str, name))
            } else if trailing_dot_component(&s) == Some(".") {
                // An explicitly named target directory can itself be a link.
                let base = if dst_base.is_symlink() {
                    fs::canonicalize(&dst_base).unwrap_or_else(|_| dst_base.clone())
                } else {
                    dst_base.clone()
                };
                (base, dst_str.clone())
            } else {
                match sp.file_name() {
                    Some(name) => (path::win_verbatim_if_trailing(dst_base.join(name)), join_disp(&dst_str, &path::disk_name(name))),
                    None => (dst_base.clone(), dst_str.clone()),
                }
            }
        } else {
            (dst_base.clone(), dst_str.clone())
        };
        let track_mode = if hlinks.is_some() { BackupMode::None } else { opts.backup };
        let mut key = Outputs::key(&dp, track && !(opts.recursive && sp.is_dir()), track_mode);
        // --parents can write the same basename under distinct directories.
        // Resolve only the parent so aliases of a directory compare equal,
        // without following a final symlink or collapsing distinct hard links.
        if parents {
            if let (Some(name), Some(parent)) = (&mut key, dp.parent()) {
                let dir = fs::canonicalize(parent).unwrap_or_else(|_| path::normalize(parent));
                *name = dir.join(&*name).into_os_string();
            }
        }
        if let Some(first) = outputs.previous(&key) {
            if opts.backup == BackupMode::Numbered {
                // The previous output will move to a numbered backup. A later
                // hard link to its source must not link to the new contents.
                if let Some(map) = &mut hlinks {
                    map.retain(|_, path| !same_dir_entry(path, &dp));
                }
            } else {
                if same_dir_entry(&resolved_sources[first], &sp) {
                    io.errf(format_args!("cp: warning: source file '{}' specified more than once\n", s));
                } else {
                    // GNU cp asks about an eligible overwrite *before* refusing
                    // to clobber a previous output. Do not take the next
                    // operand's answer for a missing, same-file or stale source.
                    if opts.inter == CpInter::Ask {
                        let sm = if top_deref { fs::metadata(&sp) } else { fs::symlink_metadata(&sp) };
                        let dm = fs::symlink_metadata(&dp);
                        if let (Ok(src), Ok(dst)) = (sm, dm) {
                            let stale = opts.upd == CpUpd::Older
                                && matches!((src.modified(), dst.modified()), (Ok(s), Ok(d)) if s <= d);
                            if stale { continue; }
                            if !src.is_dir() && (opts.hard_link || symbolic || !same_file_id(&sp, &dp, top_deref, !opts.remove_destination))
                                && !confirm_prompt(io, format_args!("cp: overwrite '{}'? ", dst_disp))
                            {
                                st = 1;
                                continue;
                            }
                        }
                    }
                    just_created(io, "cp", &dst_disp, &s);
                    st = 1;
                }
                continue;
            }
        }
        let src_is_win_null = path::IS_WIN && !symbolic && (s == "/dev/null" || sp == Path::new("NUL"));
        let dst_is_win_null = path::IS_WIN && !symbolic && !into_dir && (dst_str == "/dev/null" || dst_base == Path::new("NUL"));
        let res = match (src_dev_fd, dst_dev_fd) {
            (Some(sfd), Some(dfd)) => copy_fd_to_fd(sfd, dfd, &s, &dst_disp, &opts, io),
            (None, Some(dfd)) if src_is_win_null => copy_reader_to_fd(std::io::empty(), dfd, &s, &dst_disp, &opts, io),
            (None, Some(dfd)) => copy_file_to_fd(&sp, dfd, &s, &dst_disp, &opts, top_deref, io),
            (Some(sfd), None) => copy_fd_to_file(sfd, &dp, &s, &dst_disp, &opts, io, resolved_sources),
            (None, None) if src_is_win_null && dst_is_win_null => {
                if opts.verbose {
                    io.outf(format_args!("'{}' -> '{}'\n", s, dst_disp));
                }
                Ok(())
            }
            (None, None) if src_is_win_null => {
                copy_reader_to_file(None, &dp, &s, &dst_disp, &opts, io, resolved_sources)
            }
            (None, None) if dst_is_win_null => {
                // Verify source is a readable non-directory, then sink to NUL.
                let smeta = if top_deref { fs::metadata(&sp) } else { fs::symlink_metadata(&sp) };
                match smeta {
                    Ok(m) if m.is_dir() => Err(CopyErr::Msg(format!("-r not specified; omitting directory '{}'", s))),
                    Ok(_) if opts.attributes_only => Ok(()),
                    Ok(_) => match File::open(&sp) {
                        Ok(mut rf) => {
                            let mut sink = std::io::sink();
                            std::io::copy(&mut rf, &mut sink)
                                .map(|_| {
                                    if opts.verbose {
                                        io.outf(format_args!("'{}' -> '{}'\n", s, dst_disp));
                                    }
                                })
                                .map_err(|e| copy_io_err("error reading", &s, &e))
                        }
                        Err(e) => Err(copy_io_err("cannot open", &s, &e)),
                    },
                    Err(e) => Err(copy_io_err("cannot stat", &s, &e)),
                }
            }
            (None, None) => {
                if opts.recursive
                    && (if top_deref { fs::metadata(&sp) } else { fs::symlink_metadata(&sp) })
                        .map_or(false, |m| m.is_dir())
                    && is_inside(&dp, &sp)
                {
                    io.errf(format_args!("cp: cannot copy a directory, '{}', into itself, '{}'\n", s, dst_disp));
                    st = 1;
                    continue;
                }
                copy_one(&sp, &dp, &s, &dst_disp, &opts, None, io, &mut hlinks, resolved_sources)
            }
        };
        if let Err(e) = res {
            if let CopyErr::Msg(msg) = e {
                crate::applets::err_msg(io, "cp", &(msg));
            }
            st = 1;
        } else {
            outputs.record(key, &dp, src_idx, opts.backup);
            if parent_depth != 0 && (opts.preserve_times || opts.preserve_mode) {
                for (from, to) in sp.ancestors().zip(dp.ancestors()).skip(1).take(parent_depth) {
                    if let Err(e) = fs::metadata(from).and_then(|m| preserve_path_attributes(to, &m, &opts)) {
                        err_act(io, "cp: preserving attributes for", &path::disk_name(to.as_os_str()), &e);
                        st = 1;
                    }
                }
            }
        }
    }
    st
}

thread_local! {
    /// canonical paths of the directories `copy_one` is inside (cycle check)
    static CP_ANCESTORS: std::cell::RefCell<Vec<PathBuf>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// `dst` is `src` itself or somewhere below it (both resolved through symlinks; `dst` may not
/// exist yet, so its nearest existing ancestor is resolved and the rest appended).
fn is_inside(dst: &Path, src: &Path) -> bool {
    let Ok(s) = fs::canonicalize(src) else { return false };
    let mut rest: Vec<std::ffi::OsString> = vec![];
    let mut cur = path::normalize(dst);
    loop {
        if let Ok(c) = fs::canonicalize(&cur) {
            let mut full = c;
            for r in rest.iter().rev() {
                full.push(r);
            }
            return full.starts_with(&s);
        }
        match (cur.file_name().map(|n| n.to_os_string()), cur.parent().map(|p| p.to_path_buf())) {
            (Some(n), Some(p)) => {
                rest.push(n);
                cur = if p.as_os_str().is_empty() { PathBuf::from(".") } else { p };
            }
            _ => return false,
        }
    }
}

/// The last component is `.` or `..` (`.`, `./`, `a/..`, `../..`), which GNU rm refuses.
fn is_dot_or_dotdot(f: &str) -> bool {
    trailing_dot_component(f).is_some()
}

/// `/` (or a Windows drive / share root such as `C:\`), after resolving `..` and symlinks.
fn is_root_dir(p: &Path) -> bool {
    let c = fs::canonicalize(p).unwrap_or_else(|_| path::normalize(p));
    c.parent().is_none()
}

// ========================================================================= mv

#[derive(Clone, Copy, PartialEq, Eq)]
enum BackupMode {
    None,
    Simple,
    Existing,
    Numbered,
}

fn parse_backup_mode(s: &str) -> Option<BackupMode> {
    if s.is_empty() {
        return None;
    }
    const TABLE: &[(&str, BackupMode)] = &[
        ("none", BackupMode::None),
        ("off", BackupMode::None),
        ("numbered", BackupMode::Numbered),
        ("t", BackupMode::Numbered),
        ("existing", BackupMode::Existing),
        ("nil", BackupMode::Existing),
        ("simple", BackupMode::Simple),
        ("never", BackupMode::Simple),
    ];
    let mut hit: Option<BackupMode> = None;
    for &(name, mode) in TABLE {
        if name == s {
            return Some(mode);
        }
        if name.starts_with(s) {
            if let Some(prev) = hit {
                if prev != mode {
                    return None;
                }
            }
            hit = Some(mode);
        }
    }
    hit
}

// Compare and increment canonical decimal strings, including suffixes
// wider than u64. Invalid numbers such as .~0~ and .~004~ are ignored.
fn next_numbered_backup(dp: &Path) -> std::io::Result<Option<String>> {
    let Some(fname) = dp.file_name().map(path::disk_name) else { return Ok(None) };
    let parent = dp.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or_else(|| Path::new("."));
    let mut max = Vec::new();
    for ent in fs::read_dir(parent)? {
        let name = ent?.file_name();
        let s = path::disk_name(&name);
        let Some((start, rest)) = s.rsplit_once(".~") else { continue };
        if start != fname {
            #[cfg(not(windows))]
            continue;
            #[cfg(windows)]
            if !win_case_eq(start.as_ref(), std::ffi::OsStr::new(fname.as_ref())) { continue; }
        }
        let Some(rest) = rest.strip_suffix('~') else { continue };
        let digits = rest.as_bytes();
        if !rest.starts_with('0') && digits.iter().all(u8::is_ascii_digit)
            && (digits.len(), digits) > (max.len(), max.as_slice())
        {
            max.clear();
            max.extend_from_slice(digits);
        }
    }
    if max.is_empty() {
        return Ok(None);
    }
    let mut i = max.len();
    while i > 0 && max[i - 1] == b'9' {
        i -= 1;
        max[i] = b'0';
    }
    if i == 0 {
        max.insert(0, b'1');
    } else {
        max[i - 1] += 1;
    }
    Ok(String::from_utf8(max).ok())
}

pub fn mv_with_ctx(args: &[String], io: &Io, cwd: &Path, backup_ctx: Option<&str>) -> i32 {
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Inter { Default, Yes, Ask, No }
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Upd { All, Older, None, NoneFail }
    let mut transfer = TransferOpts::default();
    let (mut inter, mut upd) = (Inter::Default, Upd::All);
    let (mut verbose, mut no_target_dir, mut strip_slashes) = (false, false, false);
    let mut ops = Vec::new();
    let mut done = false;
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        if !done && a == "--" {
            done = true;
        } else if !done && a.starts_with('-') && a.len() > 1 {
            if a == "--force" { inter = Inter::Yes; }
            else if a == "--no-clobber" { inter = Inter::No; if upd == Upd::NoneFail { upd = Upd::None; } }
            else if a == "--interactive" { inter = Inter::Ask; }
            else if a == "--update" { upd = Upd::Older; }
            else if let Some(u) = a.strip_prefix("--update=") {
                match u {
                    "older" => upd = Upd::Older,
                    "none" => upd = Upd::None,
                    "none-fail" => upd = Upd::NoneFail,
                    "all" => upd = Upd::All,
                    _ => {
                        crate::applets::err_arg_for(io, "mv", &(u), "--update");
                        return 1;
                    }
                }
            }
            else if a == "--verbose" { verbose = true; }
            else if a == "--strip-trailing-slashes" { strip_slashes = true; }
            else if a == "--no-target-directory" { no_target_dir = true; }
            else if !a.starts_with("--") {
                let bs = a.as_bytes();
                let mut k = 1;
                while k < bs.len() {
                    match bs[k] {
                        b'f' => inter = Inter::Yes,
                        b'n' => { inter = Inter::No; if upd == Upd::NoneFail { upd = Upd::None; } }
                        b'u' => upd = Upd::Older,
                        b'v' => verbose = true,
                        b'b' => transfer.backup = Some(None),
                        b'T' => no_target_dir = true,
                        b'i' => inter = Inter::Ask,
                        b'S' | b't' => {
                            let opt = if bs[k] == b't' { "-t" } else { "-S" };
                            let v = (k + 1 < bs.len()).then(|| &a[k + 1..]);
                            if !transfer.parse("mv", opt, v, args, &mut i, io) {
                                return 1;
                            }
                            break;
                        }
                        c => {
                            crate::applets::err_invalid_opt(io, "mv", c as char);
                            return 1;
                        }
                    }
                    k += 1;
                }
            } else if !transfer.parse("mv", a, None, args, &mut i, io) {
                return 1;
            }
        } else {
            ops.push(a.to_string());
        }
        i += 1;
    }

    let target_dir = transfer.target.take();
    let wants_backup = transfer.wants_backup();
    let Some((backup, backup_suffix)) = transfer.finish("mv", backup_ctx, io) else { return 1 };
    if no_target_dir && target_dir.is_some() {
        io.err("mv: cannot combine --target-directory (-t) and --no-target-directory (-T)\n");
        return 1;
    }
    if wants_backup && (inter == Inter::No || upd == Upd::None || upd == Upd::NoneFail) {
        io.err("mv: cannot combine --backup with --exchange, -n, or --update=none-fail\n");
        return 1;
    }
    if strip_slashes {
        let n = ops.len().saturating_sub(usize::from(target_dir.is_none()));
        for s in &mut ops[..n] {
            let original = s.clone();
            if strip_source_slashes(s) {
                let source = path::resolve(cwd, s);
                if !source.is_dir() && fs::symlink_metadata(&source).is_ok() {
                    io.errf(format_args!("mv: cannot move '{}': Not a directory\n", original));
                    return 1;
                }
            }
        }
    }
    let mut case_rename = false;
    let (sources, dst_str, into_dir) = if let Some(td) = target_dir {
        if ops.is_empty() {
            io.err("mv: missing file operand\n");
            return 1;
        }
        (ops, td, true)
    } else {
        if ops.len() < 2 {
            io.err("mv: missing destination file operand\n");
            return 1;
        }
        if no_target_dir && ops.len() > 2 {
            crate::applets::err_extra(io, "mv", &(ops[2]));
            return 1;
        }
        let dst = ops.pop().unwrap();
        let dst_p = path::resolve(cwd, &dst);
        // On case-insensitive Windows NTFS, `mv readme README` is a case-only rename of the same
        // directory entry, NOT moving `readme` into `README/readme`.
        case_rename = path::IS_WIN && ops.len() == 1
            && win_case_rename(&path::resolve(cwd, &ops[0]), &dst_p);
        let into = !no_target_dir && !case_rename && (ops.len() > 1 || dst_p.is_dir());
        (ops, dst, into)
    };
    let dst_base = path::resolve(cwd, &dst_str);
    if into_dir && !dst_base.is_dir() {
        io.errf(format_args!("mv: target '{}' is not a directory\n", dst_str));
        return 1;
    }
    let mut st = 0;
    let track = sources.len() > 1 && inter != Inter::No && upd != Upd::None;
    let mut outputs = Outputs::new(cwd, &sources);
    for (src_idx, s) in sources.into_iter().enumerate() {
        let sp = outputs.protected[src_idx].clone();
        let dot_comp = trailing_dot_component(&s);
        let (dp, dst_disp) = if into_dir {
            if let Some(dc) = dot_comp {
                (dst_base.join(dc), join_disp(&dst_str, dc))
            } else {
                match sp.file_name() {
                    Some(name) => (path::win_verbatim_if_trailing(dst_base.join(name)), join_disp(&dst_str, &path::disk_name(name))),
                    None => (dst_base.clone(), dst_str.clone()),
                }
            }
        } else {
            (dst_base.clone(), dst_str.clone())
        };
        let sp_meta = match fs::symlink_metadata(&sp) {
            Ok(m) => m,
            Err(e) => {
                err_act(io, "mv: cannot stat", &s, &e);
                st = 1;
                continue;
            }
        };
        if dot_comp.is_some() || (!into_dir && is_dot_or_dotdot(&dst_str)) {
            io.errf(format_args!("mv: cannot move '{}' to '{}': Device or resource busy\n", s, dst_disp));
            st = 1;
            continue;
        }
        #[cfg(windows)]
        let dir_link = std::os::windows::fs::FileTypeExt::is_symlink_dir(&sp_meta.file_type());
        #[cfg(not(windows))]
        let dir_link = false;
        if !into_dir && !sp_meta.is_dir() && !(case_rename && dir_link) && has_trailing_slash(&dst_str) {
            io.errf(format_args!("mv: cannot move '{}' to '{}': Not a directory\n", s, dst_disp));
            st = 1;
            continue;
        }
        let key = Outputs::key(&dp, track, backup);
        if outputs.previous(&key).is_some() {
            just_created(io, "mv", &dst_disp, &s);
            st = 1;
            continue;
        }
        // Moving a junction into its own target creates a self-referential
        // loop, even with an explicit -t or an alias of the same directory.
        if dir_link && !case_rename && dp.parent().is_some_and(|p| is_inside(p, &sp)) {
            io.errf(format_args!("mv: cannot move '{}' to a subdirectory of itself, '{}'\n", s, dst_disp));
            st = 1;
            continue;
        }
        // GNU: a directory cannot go below itself. Without this check the rename failed and
        // the copy fallback copied the directory into itself until paths grew too long.
        if sp_meta.is_dir() && !case_rename && is_inside(&dp, &sp) {
            if fs::canonicalize(&dp).ok() != fs::canonicalize(&sp).ok() || !into_dir {
                io.errf(format_args!("mv: cannot move '{}' to a subdirectory of itself, '{}'\n", s, dst_disp));
                st = 1;
                continue;
            }
        }
        let mut do_backup = false;
        let mut replace_empty_dir = false;
        // A directory case change does not overwrite a child. Regular
        // files still obey the caller's overwrite policy.
        if let Some(dp_meta) = fs::symlink_metadata(&dp).ok().filter(|_| !case_rename || sp_meta.is_file()) {
            if inter == Inter::No || upd == Upd::None {
                continue;
            }
            if upd == Upd::NoneFail {
                crate::applets::err_val(io, "mv", "not replacing", &(dst_disp));
                st = 1;
                continue;
            }
            let same_entry = same_dir_entry(&sp, &dp);
            let has_backup = backup != BackupMode::None;
            if !case_rename && same_file_id(&sp, &dp, false, false) {
                if !(has_backup && !same_entry) {
                    io.errf(format_args!("mv: '{}' and '{}' are the same file\n", s, dst_disp));
                    st = 1;
                    continue;
                }
            }
            if upd == Upd::Older {
                if let (Ok(st_m), Ok(dt_m)) = (sp_meta.modified(), dp_meta.modified()) {
                    if st_m <= dt_m {
                        continue;
                    }
                }
            }
            if inter == Inter::Ask && !confirm_prompt(io, format_args!("mv: overwrite '{}'? ", dst_disp)) {
                st = 1;
                continue;
            }
            let src_dir = sp_meta.is_dir();
            let dst_dir = dp_meta.is_dir();
            if has_backup {
                do_backup = !same_entry;
            } else if src_dir && dst_dir {
                // R7: Never silently merge into an existing non-empty directory!
                let is_empty = fs::read_dir(&dp).map(|mut rd| rd.next().is_none()).unwrap_or(false);
                if !is_empty {
                    io.errf(format_args!("mv: cannot overwrite '{}': Directory not empty\n", dst_disp));
                    st = 1;
                    continue;
                }
                replace_empty_dir = true;
            } else if src_dir && !dst_dir {
                io.errf(format_args!("mv: cannot overwrite non-directory '{}' with directory '{}'\n", dst_disp, s));
                st = 1;
                continue;
            } else if !src_dir && dst_dir {
                io.errf(format_args!("mv: cannot overwrite directory '{}' with non-directory\n", dst_disp));
                st = 1;
                continue;
            }
        }
        // Copy into our own fresh directory. A partial tree is never visible
        // at dp and failure cleanup never recursively deletes an existing dp.
        let mut notice = String::new();
        let mut copy_dir = None;
        let result = (|| -> Result<(), CopyErr> {
            // When replacing a directory or making a backup, check the
            // volumes before displacing the destination. Otherwise let the
            // normal rename report EXDEV (including on mounted volumes).
            let mut across = (do_backup || replace_empty_dir)
                && matches!((file_id_nlink(&sp, false), dp.parent().and_then(|p| file_id_nlink(p, true))),
                            (Some((a, _, _)), Some((b, _, _))) if a != b);
            loop {
                let tmp;
                let from = if across {
                    let dir = unique_sibling_path(&dp, "mv");
                    crate::shell::create_private_temp_dir(&dir).map_err(|e| copy_io_err("cannot stage", &dst_disp, &e))?;
                    tmp = dir.join("entry");
                    copy_dir = Some(dir);
                    let opts = CpOpts {
                        moving: true, one_file_system: false, sparse: false, reflink: false,
                        recursive: true, force: true, remove_destination: false,
                        inter: CpInter::Default, upd: CpUpd::All, preserve_mode: true, default_mode: false, preserve_times: true,
                        preserve_links: true, hard_link: false, symbolic_link_cwd: None, attributes_only: false, verbose: false, deref: CpDeref::Never,
                        backup: BackupMode::None, backup_suffix: String::new(),
                    };
                    copy_one(&sp, &tmp, &s, &dst_disp, &opts, None, io, &mut Some(HardlinkMap::default()), &[])?;
                    &tmp
                } else {
                    &sp
                };
                let staged = if do_backup {
                    stage_backup(Some(&sp), &dp, &dst_disp, backup, &backup_suffix, &outputs.protected, false)?
                } else if replace_empty_dir {
                    Some(StagedBackup::stage(&dp, &unique_sibling_path(&dp, "old"), &dst_disp)?)
                } else {
                    None
                };
                if let Err(e) = commit_replace_entry(from, &dp) {
                    if let Some(sb) = staged {
                        sb.rollback();
                    }
                    if !across && is_cross_device_err(&e) {
                        across = true;
                        continue;
                    }
                    return Err(CopyErr::Msg(format!("cannot move '{}' to '{}': {}", s, dst_disp, io_err(&e))));
                }
                if let Some(sb) = staged {
                    if do_backup && verbose { notice = backup_notice(&dst_disp, &sb); }
                    let cleanup = if replace_empty_dir { remove_dir_entry(&sb.bp) } else { sb.finish() };
                    cleanup.map_err(|e| copy_io_err("cannot clean up backup for", &dst_disp, &e))?;
                }
                return Ok(());
            }
        })();
        if let Some(tmp) = &copy_dir {
            if let Err(e) = remove_tree(tmp, true) {
                err_act(io, "mv: cannot remove", &path::disk_name(tmp.as_os_str()), &e);
                st = 1;
            }
        }
        if let Err(e) = result {
            if let CopyErr::Msg(msg) = e {
                crate::applets::err_msg(io, "mv", &msg);
            }
            st = 1;
            continue;
        }
        outputs.record(key, &dp, src_idx, backup);
        if copy_dir.is_some() {
            if let Err(e) = remove_tree(&sp, true) {
                err_act(io, "mv: cannot remove", &s, &e);
                st = 1;
                continue;
            }
        }
        if verbose {
            io.outf(format_args!("renamed '{}' -> '{}'{}\n", s, dst_disp, notice));
        }
    }
    st
}

// ========================================================================= touch

fn days_in_month(y: i64, m: u32) -> u32 {
    match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            let leap = (y % 4 == 0 && y % 100 != 0) || (y % 400 == 0);
            if leap { 29 } else { 28 }
        }
        _ => 0,
    }
}

fn parse_touch_t(s: &str, tz: Option<&str>) -> Option<SystemTime> {
    let (main, sec_s) = match s.split_once('.') {
        Some((a, b)) => {
            if b.len() != 2 || !b.bytes().all(|c| c.is_ascii_digit()) {
                return None;
            }
            (a, b)
        }
        None => (s, "0"),
    };
    if !main.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let sec: i64 = sec_s.parse().ok()?;
    let (y, m, d, h, min): (i64, u32, u32, i64, i64) = match main.len() {
        8 => {
            let now_secs = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs() as i64;
            let off = sys_ops::resolve_tz_at(tz, false, now_secs).0;
            let (cy, _, _) = sys_ops::civil_from_days((now_secs + off).div_euclid(86400));
            (cy, main[0..2].parse().ok()?, main[2..4].parse().ok()?, main[4..6].parse().ok()?, main[6..8].parse().ok()?)
        }
        10 => {
            let yy: i64 = main[0..2].parse().ok()?;
            let y = if yy >= 69 { 1900 + yy } else { 2000 + yy };
            (y, main[2..4].parse().ok()?, main[4..6].parse().ok()?, main[6..8].parse().ok()?, main[8..10].parse().ok()?)
        }
        12 => (
            main[0..4].parse().ok()?,
            main[4..6].parse().ok()?,
            main[6..8].parse().ok()?,
            main[8..10].parse().ok()?,
            main[10..12].parse().ok()?,
        ),
        _ => return None,
    };
    if !(1..=12).contains(&m) || d == 0 || d > days_in_month(y, m) || !(0..=23).contains(&h) || !(0..=59).contains(&min) || !(0..=60).contains(&sec) {
        return None;
    }
    let days = sys_ops::days_from_civil(y, m, d);
    let wall = days * 86400 + h * 3600 + min * 60 + sec;
    let init_off = sys_ops::resolve_tz_at(tz, false, wall).0;
    let o_guess = sys_ops::resolve_tz_at(tz, false, wall - init_off).0;
    let o_before = sys_ops::resolve_tz_at(tz, false, wall - o_guess - 43200).0;
    let o_after = sys_ops::resolve_tz_at(tz, false, wall - o_guess + 43200).0;
    let mut epoch = None;
    for cand_off in [o_before, o_guess, o_after] {
        let t = wall - cand_off;
        if sys_ops::resolve_tz_at(tz, false, t).0 == cand_off {
            epoch = Some(t);
            break;
        }
    }
    let secs = epoch?;
    epoch_to_systime(secs, 0)
}

fn epoch_to_systime(secs: i64, ns: u32) -> Option<SystemTime> {
    if secs >= 0 {
        UNIX_EPOCH.checked_add(Duration::new(secs as u64, ns))
    } else if ns == 0 {
        UNIX_EPOCH.checked_sub(Duration::from_secs(secs.unsigned_abs()))
    } else {
        UNIX_EPOCH.checked_sub(Duration::new((secs + 1).unsigned_abs(), 1_000_000_000 - ns))
    }
}

fn systime_to_epoch(st: SystemTime) -> (i64, u32) {
    match st.duration_since(UNIX_EPOCH) {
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

fn set_path_times(p: &Path, atime: Option<SystemTime>, mtime: Option<SystemTime>, no_deref: bool) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;
        fn to_ts(t: Option<SystemTime>) -> libc::timespec {
            let Some(st) = t else {
                return libc::timespec { tv_sec: 0, tv_nsec: libc::UTIME_OMIT };
            };
            let (secs, ns) = systime_to_epoch(st);
            libc::timespec { tv_sec: secs as _, tv_nsec: ns as _ }
        }
        let c_path = CString::new(p.as_os_str().as_bytes())
            .map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidInput, "invalid path"))?;
        let times = [to_ts(atime), to_ts(mtime)];
        let flags = if no_deref { libc::AT_SYMLINK_NOFOLLOW } else { 0 };
        let rc = unsafe { libc::utimensat(libc::AT_FDCWD, c_path.as_ptr(), times.as_ptr(), flags) };
        if rc != 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(())
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_WRITE_ATTRIBUTES: u32 = 0x0100;
        const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        let flags = FILE_FLAG_BACKUP_SEMANTICS | if no_deref { FILE_FLAG_OPEN_REPARSE_POINT } else { 0 };
        let file = OpenOptions::new()
            .access_mode(FILE_WRITE_ATTRIBUTES)
            .custom_flags(flags)
            .open(p)?;
        touch_handle(&file, atime, mtime)
    }
}

fn touch_handle(file: &File, atime: Option<SystemTime>, mtime: Option<SystemTime>) -> std::io::Result<()> {
    let mut ft = fs::FileTimes::new();
    if let Some(a) = atime { ft = ft.set_accessed(a); }
    if let Some(m) = mtime { ft = ft.set_modified(m); }
    file.set_times(ft)
}

#[inline(never)]
pub fn touch_with_tz(args: &[String], io: &Io, cwd: &Path, tz: Option<&str>) -> i32 {
    let (mut no_create, mut no_deref, mut only_a, mut only_m) = (false, false, false, false);
    let mut ref_file: Option<String> = None;
    let mut date_spec: Option<String> = None;
    let mut t_spec: Option<String> = None;
    let mut files = Vec::new();
    let mut done = false;
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        if !done && a == "--" {
            done = true;
        } else if !done && a.starts_with('-') && a.len() > 1 {
            if a == "--no-create" { no_create = true; }
            else if a == "--no-dereference" { no_deref = true; }
            else if a == "--date" {
                i += 1;
                let Some(sp) = args.get(i) else {
                    crate::applets::err_opt_arg(io, "touch", "--date");
                    return 1;
                };
                date_spec = Some(sp.clone());
            } else if let Some(sp) = a.strip_prefix("--date=") {
                date_spec = Some(sp.to_string());
            } else if a == "--reference" {
                i += 1;
                let Some(rf) = args.get(i) else {
                    crate::applets::err_opt_arg(io, "touch", "--reference");
                    return 1;
                };
                ref_file = Some(rf.clone());
            } else if let Some(rf) = a.strip_prefix("--reference=") {
                ref_file = Some(rf.to_string());
            } else if a == "--time" || a.starts_with("--time=") {
                let w = if let Some(w) = a.strip_prefix("--time=") {
                    w
                } else {
                    i += 1;
                    match args.get(i) {
                        Some(s) => s.as_str(),
                        None => {
                            crate::applets::err_opt_arg(io, "touch", "--time");
                            return 1;
                        }
                    }
                };
                match w {
                    "atime" | "access" | "use" => only_a = true,
                    "mtime" | "modify" => only_m = true,
                    _ => {
                        crate::applets::err_arg_for(io, "touch", w, "--time");
                        return 1;
                    }
                }
            } else if !a.starts_with("--") {
                let mut chars = a[1..].chars();
                while let Some(c) = chars.next() {
                    match c {
                        'c' => no_create = true,
                        'a' => only_a = true,
                        'm' => only_m = true,
                        'f' => {}
                        'h' => no_deref = true,
                        'd' => {
                            let sp = if !chars.as_str().is_empty() {
                                chars.as_str()
                            } else {
                                i += 1;
                                match args.get(i) {
                                    Some(s) => s.as_str(),
                                    None => { io.err("touch: option requires an argument -- 'd'\n"); return 1; }
                                }
                            };
                            date_spec = Some(sp.to_string());
                            break;
                        }
                        'r' => {
                            let rf = if !chars.as_str().is_empty() {
                                chars.as_str()
                            } else {
                                i += 1;
                                match args.get(i) {
                                    Some(s) => s.as_str(),
                                    None => { io.err("touch: option requires an argument -- 'r'\n"); return 1; }
                                }
                            };
                            ref_file = Some(rf.to_string());
                            break;
                        }
                        't' => {
                            let sp = if !chars.as_str().is_empty() {
                                chars.as_str()
                            } else {
                                i += 1;
                                match args.get(i) {
                                    Some(s) => s.as_str(),
                                    None => { io.err("touch: option requires an argument -- 't'\n"); return 1; }
                                }
                            };
                            t_spec = Some(sp.to_string());
                            break;
                        }
                        _ => {
                            crate::applets::err_invalid_opt(io, "touch", c);
                            return 1;
                        }
                    }
                }
            } else {
                crate::applets::err_unrec_opt(io, "touch", a);
                return 1;
            }
        } else {
            files.push(a.to_string());
        }
        i += 1;
    }
    if files.is_empty() {
        io.err("touch: missing file operand\n");
        return 1;
    }
    if t_spec.is_some() && (ref_file.is_some() || date_spec.is_some()) {
        io.err("touch: cannot specify times from more than one source\n");
        return 1;
    }
    let ref_times = if let Some(ref rf) = ref_file {
        let rp = path::resolve(cwd, rf);
        let md = if no_deref { fs::symlink_metadata(&rp) } else { fs::metadata(&rp) };
        match md.and_then(|m| Ok((m.accessed()?, m.modified()?))) {
            Ok(pair) => Some(pair),
            Err(e) => { err_act(io, "touch: failed to get attributes of", rf, &e); return 1; }
        }
    } else {
        None
    };
    let (target_a, target_m) = if let Some(ref sp) = date_spec {
        let parse = |base| sys_ops::parse_date_with_base(sp, None, tz, false, base)
            .and_then(|(s, n)| epoch_to_systime(s, n).ok_or_else(|| format!("invalid date '{}'", sp)));
        let times = match ref_times {
            Some((a, m)) => parse(Some(systime_to_epoch(a)))
                .and_then(|ta| parse(Some(systime_to_epoch(m))).map(|tm| (ta, tm))),
            None => parse(None).map(|t| (t, t)),
        };
        match times {
            Ok(pair) => pair,
            Err(e) => { crate::applets::err_msg(io, "touch", &e); return 1; }
        }
    } else if let Some(ref sp) = t_spec {
        match parse_touch_t(sp, tz) {
            Some(t) => (t, t),
            None => { crate::applets::err_val(io, "touch", "invalid date format", &(sp)); return 1; }
        }
    } else if let Some(pair) = ref_times {
        pair
    } else {
        let now = SystemTime::now();
        (now, now)
    };
    let set_a = only_a || !only_m;
    let set_m = only_m || !only_a;
    let mut st = 0;
    for f in files {
        if f == "-" {
            if let Some(stdout) = io.get_fd(1) {
                #[cfg(windows)]
                let pipe = {
                    use std::os::windows::io::AsRawHandle;
                    use windows_sys::Win32::Storage::FileSystem::{GetFileType, FILE_TYPE_CHAR, FILE_TYPE_PIPE};
                    // SAFETY: stdout owns a live handle for the duration of the call.
                    let kind = unsafe { GetFileType(stdout.as_raw_handle()) };
                    if kind == FILE_TYPE_CHAR { continue; }
                    kind == FILE_TYPE_PIPE
                };
                #[cfg(unix)]
                let pipe = {
                    use std::os::unix::fs::FileTypeExt;
                    stdout.metadata().is_ok_and(|m| m.file_type().is_fifo())
                };
                if pipe {
                    io.err("touch: setting times of '-': Invalid argument\n");
                    st = 1;
                    continue;
                }
                if let Err(e) = touch_handle(stdout, set_a.then_some(target_a), set_m.then_some(target_m)) {
                    err_act(io, "touch: setting times of", &f, &e);
                    st = 1;
                }
            } else if !no_create {
                io.err("touch: setting times of '-': Bad file descriptor\n");
                st = 1;
            }
            continue;
        }
        let p = path::resolve(cwd, &f);
        if no_deref {
            if no_create && fs::symlink_metadata(&p).is_err() {
                continue;
            }
        } else if !p.exists() {
            if no_create {
                continue;
            }
            if let Err(e) = crate::umask::open_create(&p, OpenOptions::new().create(true).write(true)) {
                err_act(io, "touch: cannot touch", &f, &e);
                st = 1;
                continue;
            }
        }
        if let Err(e) = set_path_times(&p, set_a.then_some(target_a), set_m.then_some(target_m), no_deref) {
            err_act(io, "touch: setting times of", &f, &e);
            st = 1;
        }
    }
    st
}

// ========================================================================= ln

fn copy_link(src: &Path, dst: &Path, meta: &fs::Metadata) -> std::io::Result<()> {
    #[cfg(windows)]
    let dir = std::os::windows::fs::FileTypeExt::is_symlink_dir(&meta.file_type());
    #[cfg(not(windows))]
    let dir = { let _ = meta; false };
    #[cfg(windows)]
    if dir && copy_junction(src, dst)? {
        return Ok(());
    }
    make_symlink_inner(&fs::read_link(src)?, dst, dir)
}

// Junctions can be copied without symlink privileges. Preserve the mount
// point's exact print and substitute names, including for a dangling link.
#[cfg(windows)]
fn copy_junction(src: &Path, dst: &Path) -> std::io::Result<bool> {
    use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::Storage::FileSystem::*;
    const FSCTL_GET_REPARSE_POINT: u32 = 0x900a8;
    const FSCTL_SET_REPARSE_POINT: u32 = 0x900a4;
    const IO_REPARSE_TAG_MOUNT_POINT: u32 = 0xa0000003;
    let source = OpenOptions::new().access_mode(0)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT).open(src)?;
    let mut data = vec![0u64; 2048]; // MAXIMUM_REPARSE_DATA_BUFFER_SIZE = 16 KiB
    let mut bytes = 0;
    // SAFETY: both calls are synchronous, with live handles, aligned data
    // and byte counts bounded by the allocation. Only clone mount points.
    if unsafe { DeviceIoControl(source.as_raw_handle(), FSCTL_GET_REPARSE_POINT, null(), 0,
        data.as_mut_ptr().cast(), std::mem::size_of_val(&data[..]) as u32, &mut bytes, null_mut()) } == 0
    {
        return Err(std::io::Error::last_os_error());
    }
    if data[0] as u32 != IO_REPARSE_TAG_MOUNT_POINT {
        return Ok(false);
    }
    if !(16..=16384).contains(&bytes) {
        return Err(std::io::ErrorKind::InvalidData.into());
    }
    let target = OpenOptions::new().create_new(true).write(true)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_POSIX_SEMANTICS)
        .attributes(FILE_ATTRIBUTE_DIRECTORY).open(dst)?;
    let mut returned = 0;
    if unsafe { DeviceIoControl(target.as_raw_handle(), FSCTL_SET_REPARSE_POINT, data.as_ptr().cast(),
        bytes, null_mut(), 0, &mut returned, null_mut()) } == 0
    {
        let e = std::io::Error::last_os_error();
        drop(target);
        let _ = fs::remove_dir(dst);
        return Err(e);
    }
    Ok(true)
}

#[cfg(windows)]
fn normalize_win_symlink_target(target: &Path) -> PathBuf {
    use std::ffi::OsString;
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    let mut wide: Vec<u16> = target.as_os_str().encode_wide().collect();
    for u in &mut wide {
        if *u == b'/' as u16 {
            *u = b'\\' as u16;
        }
    }
    PathBuf::from(OsString::from_wide(&wide))
}

fn make_symlink(target: &Path, link: &Path) -> std::io::Result<()> {
    make_symlink_inner(target, link, false)
}

fn make_symlink_inner(target: &Path, link: &Path, hint_dir: bool) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        // NTFS does not normalize '/' inside symlink reparse points; convert '/' -> '\' losslessly in UTF-16.
        let norm = normalize_win_symlink_target(target);
        let is_dir = {
            let resolved = if norm.is_absolute() {
                norm.clone()
            } else {
                let base = match link.parent() {
                    Some(p) if !p.as_os_str().is_empty() => p,
                    _ => Path::new("."),
                };
                base.join(&norm)
            };
            match fs::metadata(&resolved) {
                Ok(m) => m.is_dir(),
                Err(_) => {
                    hint_dir
                        || norm
                            .as_os_str()
                            .encode_wide()
                            .last()
                            .is_some_and(|u| u == b'\\' as u16)
                }
            }
        };
        if is_dir {
            std::os::windows::fs::symlink_dir(&norm, link)
        } else {
            std::os::windows::fs::symlink_file(&norm, link)
        }
    }
    #[cfg(unix)]
    {
        let _ = hint_dir;
        std::os::unix::fs::symlink(target, link)
    }
}

// Use the POSIX basename for the directory entry. The Windows device name
// belongs only in the reparse point, never in the name of the link itself.
fn ln_basename(t: &str, resolved: &Path) -> String {
    if path::IS_WIN && t == "/dev/null" {
        return "null".into();
    }
    resolved.file_name().map(|n| path::disk_name(n).into_owned())
        .unwrap_or_else(|| path::decode_path(t).into_owned())
}

fn link_display(target: &Path) -> String {
    let s = path::disk_name(target.as_os_str());
    if !path::IS_WIN { return s.into_owned(); }
    if s.eq_ignore_ascii_case(path::WIN_NULL_TARGET) {
        return "/dev/null".into();
    }
    path::native_to_posix_w(&s, true)
}

/// Compute `(shown_target, fs_target)` for `ln -s` / `ln -sr`.
/// `shown_target` preserves POSIX `/` display for `-v`; on Windows `fs_target` uses `\`
/// so NTFS reparse points resolve cleanly in both `flash-sh` and native Windows programs.
fn ln_symlink_target_w(t: &str, cwd: &Path, lp: &Path, relative: bool, win: bool) -> (String, String) {
    if win && t == "/dev/null" {
        // A bare NUL would be interpreted relative to the link's parent.
        return (t.into(), path::WIN_NULL_TARGET.into());
    }
    if relative {
        let abs_t = realpath_resolve(t, cwd, CanonMode::Missing, false, false)
            .unwrap_or_else(|_| lexical_abs(&path::resolve(cwd, t)));
        let parent = lp.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(cwd);
        let abs_l_dir = realpath_resolve(&path::disk_name(parent.as_os_str()), cwd, CanonMode::Missing, false, false)
            .unwrap_or_else(|_| lexical_abs(parent));
        if let Some(r) = rel_path(&abs_l_dir, &abs_t) {
            let rel_raw = path::disk_name(r.as_os_str());
            let shown = if path::IS_WIN { rel_raw.replace('\\', "/") } else { rel_raw.into_owned() };
            let fs_target = if win {
                shown.replace('/', "\\")
            } else {
                shown.clone()
            };
            return (shown, fs_target);
        }
        // Cross-drive fallback (e.g. C:\ vs D:\ on Windows): resolve to native absolute path.
        let abs_str = path::disk_name(abs_t.as_os_str()).into_owned();
        let shown = path::native_to_posix_w(&abs_str, win);
        let fs_target = if win { abs_str.replace('/', "\\") } else { abs_str };
        return (shown, fs_target);
    }
    let raw = if t == "/tmp"
        || t.starts_with("/tmp/")
        || (t.len() >= 2
            && t.starts_with('/')
            && t.as_bytes()[1].is_ascii_alphabetic()
            && (t.len() == 2 || t.as_bytes()[2] == b'/'))
    {
        if win { path::to_native(t) } else { t.to_string() }
    } else if !win {
        t.to_string()
    } else {
        path::decode_path(t).into_owned()
    };
    let fs_target = if win { raw.replace('/', "\\") } else { raw };
    (t.to_string(), fs_target)
}

#[inline(never)]
pub fn ln_with_ctx(args: &[String], io: &Io, cwd: &Path, backup_ctx: Option<&str>) -> i32 {
    let (mut sym, mut force, mut interactive, mut verbose, mut no_target_dir, mut no_deref, mut relative) = (false, false, false, false, false, false, false);
    let mut logical = false;
    let mut transfer = TransferOpts::default();
    let mut ops = Vec::new();
    let mut done = false;
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        if !done && a == "--" {
            done = true;
        } else if !done && a.starts_with('-') && a.len() > 1 {
            if a == "--symbolic" { sym = true; }
            else if a == "--force" { force = true; interactive = false; }
            else if a == "--interactive" { interactive = true; force = false; }
            else if a == "--verbose" { verbose = true; }
            else if a == "--no-target-directory" { no_target_dir = true; }
            else if a == "--no-dereference" { no_deref = true; }
            else if a == "--relative" { relative = true; }
            else if a == "--logical" { logical = true; }
            else if a == "--physical" { logical = false; }
            else if !a.starts_with("--") {
                let mut chars = a[1..].chars();
                while let Some(c) = chars.next() {
                    match c {
                        's' => sym = true,
                        'f' => { force = true; interactive = false; }
                        'i' => { interactive = true; force = false; }
                        'v' => verbose = true,
                        'T' => no_target_dir = true,
                        'n' => no_deref = true,
                        'r' => relative = true,
                        'L' => logical = true,
                        'P' => logical = false,
                        'b' => transfer.backup = Some(None),
                        't' | 'S' => {
                            let v = (!chars.as_str().is_empty()).then_some(chars.as_str());
                            if !transfer.parse("ln", if c == 't' { "-t" } else { "-S" }, v, args, &mut i, io) {
                                return 1;
                            }
                            break;
                        }
                        _ => {
                            crate::applets::err_invalid_opt(io, "ln", c);
                            return 1;
                        }
                    }
                }
            } else if !transfer.parse("ln", a, None, args, &mut i, io) {
                return 1;
            }
        } else {
            ops.push(a.to_string());
        }
        i += 1;
    }
    if ops.is_empty() {
        io.err("ln: missing file operand\n");
        return 1;
    }
    let target_dir = transfer.target.take();
    let Some((backup, backup_suffix)) = transfer.finish("ln", backup_ctx, io) else { return 1 };
    if relative && !sym {
        io.err("ln: cannot do --relative without --symbolic\n");
        return 1;
    }
    if no_target_dir {
        if target_dir.is_some() {
            io.err("ln: cannot combine --target-directory (-t) and --no-target-directory (-T)\n");
            return 1;
        }
        if ops.len() < 2 {
            crate::applets::err_val(io, "ln", "missing destination file operand after", &ops[0]);
            return 1;
        }
        if ops.len() > 2 {
            crate::applets::err_extra(io, "ln", &(ops[2]));
            return 1;
        }
    }
    let (targets, link_base, link_disp_base, into_dir) = if let Some(td) = target_dir {
        let p = path::resolve(cwd, &td);
        (ops, p, td, true)
    } else if ops.len() == 1 {
        let t = ops.pop().unwrap();
        let tp = path::resolve(cwd, &t);
        let name = ln_basename(&t, &tp);
        let lp = if path::IS_WIN { path::resolve_decoded(cwd, &name) } else { path::join_raw(cwd, &name) };
        (vec![t], lp, format!("./{}", name), false)
    } else {
        let dst = ops.pop().unwrap();
        let dp = path::resolve(cwd, &dst);
        let dst_is_dir = if no_deref {
            fs::symlink_metadata(&dp).map(|m| m.file_type().is_dir()).unwrap_or(false)
        } else {
            dp.is_dir()
        };
        let into = !no_target_dir && (ops.len() > 1 || dst_is_dir);
        (ops, dp, dst, into)
    };
    if into_dir {
        let ok_dir = if no_deref {
            fs::symlink_metadata(&link_base).map(|m| m.file_type().is_dir()).unwrap_or(false)
        } else {
            link_base.is_dir()
        };
        if !ok_dir {
            io.errf(format_args!("ln: target '{}': Not a directory\n", link_disp_base));
            return 1;
        }
    }
    if !into_dir && has_trailing_slash(&link_disp_base) {
        io.errf(format_args!("ln: target '{}': Not a directory\n", link_disp_base));
        return 1;
    }
    let mut st = 0;
    let track = targets.len() > 1;
    let mut outputs = Outputs::new(cwd, &targets);
    for (idx, t) in targets.into_iter().enumerate() {
        let tp = &outputs.protected[idx];
        let (lp, lp_disp) = if into_dir {
            let name = ln_basename(&t, tp);
            (path::win_verbatim_if_trailing(join_disk_name(&link_base, &name)), join_disp(&link_disp_base, &name))
        } else {
            (link_base.clone(), link_disp_base.clone())
        };
        // Derive the destination basename from the operand before following it.
        let resolved;
        let tp = if logical && !sym {
            resolved = match fs::canonicalize(tp) {
                Ok(p) => p,
                Err(e) => {
                    err_act(io, "ln: failed to access", &t, &e);
                    st = 1;
                    continue;
                }
            };
            &resolved
        } else { tp };
        let tp_opt = (!sym).then_some(tp);
        let mut replace_existing = false;
        if !sym {
            match fs::symlink_metadata(tp) {
                Err(e) => {
                    err_act(io, "ln: failed to access", &t, &e);
                    st = 1;
                    continue;
                }
                Ok(m) if m.is_dir() => {
                    io.errf(format_args!("ln: '{}': hard link not allowed for directory\n", t));
                    st = 1;
                    continue;
                }
                Ok(_) => {}
            }
        }
        let key = Outputs::key(&lp, track, backup);
        let lp_meta = fs::symlink_metadata(&lp);
        // Prompt for each replaceable destination, even when the
        // same-entry or just-created guard will veto a yes.
        if lp_meta.as_ref().is_ok_and(|m| !m.is_symlink() && m.is_dir()) {
            io.errf(format_args!("ln: '{}': cannot overwrite directory\n", lp_disp));
            st = 1;
            continue;
        }
        if interactive && lp_meta.is_ok() && !confirm_prompt(io, format_args!("ln: replace '{}'? ", lp_disp)) {
            st = 1;
            continue;
        }
        if outputs.previous(&key).is_some() {
            just_created(io, "ln", &lp_disp, &t);
            st = 1;
            continue;
        }
        if let Ok(lp_meta) = lp_meta {
            if let Some(ref tp) = tp_opt {
                if same_file_id(tp, &lp, false, false) && same_dir_entry(tp, &lp) {
                    io.errf(format_args!("ln: '{}' and '{}' are the same file\n", t, lp_disp));
                    st = 1;
                    continue;
                }
            } else if backup == BackupMode::None && !lp_meta.file_type().is_symlink() && same_dir_entry(&path::resolve(cwd, &t), &lp) {
                io.errf(format_args!("ln: '{}' and '{}' are the same file\n", t, lp_disp));
                st = 1;
                continue;
            }
            if interactive || force || backup != BackupMode::None {
                replace_existing = true;
            } else {
                let kind = if sym { "symbolic" } else { "hard" };
                io.errf(format_args!("ln: failed to create {} link '{}': File exists\n", kind, lp_disp));
                st = 1;
                continue;
            }
        }
        let mut shown_target = t.clone();
        let make_at = |dest: &Path, shown: &mut String| -> std::io::Result<()> {
            if sym {
                let (disp, targ_str) = ln_symlink_target_w(&t, cwd, &lp, relative, path::IS_WIN);
                *shown = disp;
                make_symlink(&join_disk_name(Path::new(""), &targ_str), dest)
            } else {
                fs::hard_link(tp, dest)
            }
        };
        let res = if replace_existing {
            if !sym && backup == BackupMode::None && same_file_id(tp, &lp, false, false) {
                Ok(String::new())
            } else {
                // Build the new link before touching an existing entry or backup.
                let tmp = unique_sibling_path(&lp, "ln");
                make_at(&tmp, &mut shown_target).map_err(|e| io_err(&e)).and_then(|_| {
                    let staged = stage_backup(tp_opt.map(PathBuf::as_path), &lp, &lp_disp, backup, &backup_suffix, &outputs.protected, false);
                    install_output(&tmp, &lp, &lp_disp, staged)
                })
            }
        } else {
            make_at(&lp, &mut shown_target).map(|_| String::new()).map_err(|e| io_err(&e))
        };
        match res {
            Ok(notice) => {
                outputs.record(key, &lp, idx, backup);
                if verbose {
                    let arrow = if sym { "->" } else { "=>" };
                    io.outf(format_args!("'{}' {} '{}'{}\n", lp_disp, arrow, shown_target, notice));
                }
            }
            Err(e) => {
                io.errf(format_args!("ln: failed to create link '{}': {}\n", lp_disp, e));
                st = 1;
            }
        }
    }
    st
}

// ========================================================================= ls

#[derive(Clone, Copy, PartialEq, Eq)]
enum LsSort {
    Default,
    Name,
    Time,
    Size,
    Width,
    Version,
    Ext,
    None,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum LsTimeStyle {
    Locale,
    FullIso,
    LongIso,
    Iso,
}

const FULL_ISO_TIME: &str = "%Y-%m-%d %H:%M:%S.%N %z";
const LONG_ISO_TIME: &str = "%Y-%m-%d %H:%M";

fn parse_ls_time_style(val: &str) -> Option<(LsTimeStyle, Option<String>)> {
    if let Some(fmt) = val.strip_prefix('+') {
        return Some((LsTimeStyle::Locale, Some(fmt.to_string())));
    }
    let s = val.strip_prefix("posix-").unwrap_or(val);
    match s {
        "full-iso" => Some((LsTimeStyle::FullIso, None)),
        "long-iso" => Some((LsTimeStyle::LongIso, None)),
        "iso" => Some((LsTimeStyle::Iso, None)),
        "locale" => Some((LsTimeStyle::Locale, None)),
        _ => None,
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum LsQuote {
    Literal,
    Locale,
    Shell { always: bool, escape: bool },
    C,
    CMaybe,
    Escape,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Indicator {
    None,
    Slash,
    FileType,
    Classify,
}

#[derive(Clone, Copy)]
struct LsOpts {
    all: bool,
    almost_all: bool,
    ignore_backups: bool,
    sep: char,
    c_locale: bool,
    long: bool,
    inode: bool,
    blocks: bool,
    layout: char,
    width: usize,
    color: bool,
    deref_args: bool,
    block_size: Option<u64>,
    block_unit: &'static str,
    quote: LsQuote,
    hide_control: bool,
    omit_owner: bool,
    omit_group: bool,
    numeric_ids: bool,
    deref: bool,
    recursive: bool,
    reverse: bool,
    sort_by: LsSort,
    time_kind: char, // 'm', 'u' (atime), 'c' (ctime)
    time_style: LsTimeStyle,
    human: Option<fn(u64) -> String>,
    dir_only: bool,
    indicator: Indicator,
    group_dirs_first: bool,
    posix_blocks: bool,
}

impl LsOpts {
    fn blocks_for(self, bytes: u64) -> String {
        let block = self.block_size.unwrap_or(if self.posix_blocks { 512 } else { 1024 });
        format!("{}{}", bytes.div_ceil(block), self.block_unit)
    }
}

fn push_ls_name(out: &mut String, name: &str, opts: &LsOpts) {
    let start = out.len();
    quote_ls_name(out, name, opts);
    // -q replaces nongraphic bytes left *after* quoting. In the C locale
    // each high byte is separate, even for a well-formed UTF-8 sequence.
    if !opts.hide_control || !out[start..].contains(|c: char| {
        c.is_control() || c >= crate::shell::RAW_BYTE_ESC || (opts.c_locale && !c.is_ascii())
    }) {
        return;
    }
    let quoted = out.split_off(start);
    for chunk in crate::shell::decode_raw_bytes(&quoted).utf8_chunks() {
        for c in chunk.valid().chars() {
            if opts.c_locale && !c.is_ascii() {
                out.extend(std::iter::repeat_n('?', c.len_utf8()));
            } else if c.is_control() {
                out.push('?');
            } else {
                if c >= crate::shell::RAW_BYTE_ESC { out.push(crate::shell::RAW_BYTE_ESC); }
                out.push(c);
            }
        }
        out.extend(std::iter::repeat_n('?', chunk.invalid().len()));
    }
}

fn quote_ls_name(out: &mut String, name: &str, opts: &LsOpts) {
    if opts.quote == LsQuote::Literal { out.push_str(name); return; }
    let raw = crate::shell::decode_raw_bytes(name);
    let special = |c: char| c.is_ascii_control() || (opts.c_locale && !c.is_ascii());
    let shell_escape = if let LsQuote::Shell { always, escape } = opts.quote {
        // Plain shell quoting protects separators. Other control bytes
        // only require quoting for shell-escape and may be hidden by -q.
        let control = if escape {
            raw.utf8_chunks().any(|c| !c.invalid().is_empty() || c.valid().chars().any(special))
        } else {
            name.contains(['\t', '\n', '\r'])
        };
        if !always && !control && !name.starts_with(['#', '~']) && !matches!(name, "{" | "}" | "")
            && !name.contains(|c: char| " !\"$&'()*;<=>?[\\^\x60|".contains(c))
        {
            out.push_str(name);
            return;
        }
        if name.contains('\'') && !name.contains(['"', '$', '\\', '\x60']) && !(escape && control) {
            let _ = write!(out, "\"{name}\"");
            return;
        }
        if !escape || !control {
            out.push('\'');
            out.push_str(&name.replace('\'', "'\\''"));
            out.push('\'');
            return;
        }
        true
    } else { false };
    if opts.quote == LsQuote::CMaybe && !raw.utf8_chunks().any(|chunk| {
        !chunk.invalid().is_empty() || chunk.valid().chars().any(|ch| special(ch) || ch == '"')
    }) {
        out.push_str(name);
        return;
    }
    let (open, close) = match opts.quote {
        LsQuote::C | LsQuote::CMaybe => ("\"", "\""),
        LsQuote::Locale if !opts.c_locale => ("‘", "’"),
        LsQuote::Escape => ("", ""),
        _ => ("'", "'"),
    };
    out.push_str(open);
    // shell-escape alternates literal single-quoted text and $'...' escapes.
    let mut escaped = false;
    for chunk in raw.utf8_chunks() {
        for ch in chunk.valid().chars() {
            if shell_escape {
                if special(ch) {
                    if !escaped { out.push_str("'$'"); escaped = true; }
                } else {
                    if escaped { out.push_str("''"); escaped = false; }
                    if ch == '\'' { out.push_str("'\\''"); }
                    else {
                        if ch >= crate::shell::RAW_BYTE_ESC { out.push(crate::shell::RAW_BYTE_ESC); }
                        out.push(ch);
                    }
                    continue;
                }
            }
            match ch {
                c if close.starts_with(c) => { out.push('\\'); out.push(c); }
                ' ' if opts.quote == LsQuote::Escape => out.push_str("\\ "),
                '\\' => out.push_str("\\\\"),
                '\n' => out.push_str("\\n"),
                '\r' => out.push_str("\\r"),
                '\t' => out.push_str("\\t"),
                '\x07' => out.push_str("\\a"),
                '\x08' => out.push_str("\\b"),
                '\x0c' => out.push_str("\\f"),
                '\x0b' => out.push_str("\\v"),
                c if c.is_ascii_control() || (opts.c_locale && !c.is_ascii()) => {
                    for byte in c.encode_utf8(&mut [0; 4]).as_bytes() {
                        let _ = write!(out, "\\{:03o}", byte);
                    }
                }
                c => {
                    if c >= crate::shell::RAW_BYTE_ESC { out.push(crate::shell::RAW_BYTE_ESC); }
                    out.push(c);
                }
            }
        }
        for byte in chunk.invalid() {
            if shell_escape && !escaped { out.push_str("'$'"); escaped = true; }
            let _ = write!(out, "\\{:03o}", byte);
        }
    }
    out.push_str(close);
}

fn file_time_kind(value: &str) -> Option<char> {
    match value {
        "atime" | "access" | "use" => Some('u'),
        "ctime" | "status" => Some('c'),
        "mtime" | "modification" => Some('m'),
        _ => None,
    }
}

fn ls_time_of(m: &fs::Metadata, kind: char) -> SystemTime {
    match kind {
        'u' => m.accessed().or_else(|_| m.modified()).unwrap_or(UNIX_EPOCH),
        'c' => {
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                epoch_to_systime(m.ctime(), m.ctime_nsec().clamp(0, 999_999_999) as u32).unwrap_or(UNIX_EPOCH)
            }
            #[cfg(not(unix))]
            {
                m.created().or_else(|_| m.modified()).unwrap_or(UNIX_EPOCH)
            }
        }
        _ => m.modified().unwrap_or(UNIX_EPOCH),
    }
}

fn ext_of(name: &str) -> &str {
    name.rfind('.').map_or("", |pos| &name[pos..])
}

#[inline(never)]
fn human_size_base(n: u64, base: u128, units: &[char; 6]) -> String {
    if (n as u128) < base {
        return format!("{}", n);
    }
    let mut unit_sz: u128 = base;
    let nv = n as u128;
    for &u in units {
        let tenths = (nv * 10 + unit_sz - 1) / unit_sz;
        if tenths < 100 {
            return format!("{}.{}{}", tenths / 10, tenths % 10, u);
        }
        let whole = (nv + unit_sz - 1) / unit_sz;
        if whole < base || u == 'E' {
            return format!("{}{}", whole, u);
        }
        unit_sz *= base;
    }
    format!("{}E", nv / unit_sz.max(1))
}

/// GNU `ls -lh` / `du -h` ceiling rounding (e.g. 1024 -> 1.0K, 1025 -> 1.1K, 577786 -> 565K).
#[inline(never)]
fn human_size(n: u64) -> String {
    human_size_base(n, 1024, &['K', 'M', 'G', 'T', 'P', 'E'])
}

#[inline(never)]
fn human_size_si(n: u64) -> String {
    human_size_base(n, 1000, &['k', 'M', 'G', 'T', 'P', 'E'])
}

#[cfg(unix)]
fn format_unix_perms(mode: u32) -> String {
    let mut s = [b'-'; 9];
    if mode & 0o400 != 0 { s[0] = b'r'; }
    if mode & 0o200 != 0 { s[1] = b'w'; }
    s[2] = match (mode & 0o100 != 0, mode & 0o4000 != 0) {
        (true, true) => b's',
        (false, true) => b'S',
        (true, false) => b'x',
        (false, false) => b'-',
    };
    if mode & 0o040 != 0 { s[3] = b'r'; }
    if mode & 0o020 != 0 { s[4] = b'w'; }
    s[5] = match (mode & 0o010 != 0, mode & 0o2000 != 0) {
        (true, true) => b's',
        (false, true) => b'S',
        (true, false) => b'x',
        (false, false) => b'-',
    };
    if mode & 0o004 != 0 { s[6] = b'r'; }
    if mode & 0o002 != 0 { s[7] = b'w'; }
    s[8] = match (mode & 0o001 != 0, mode & 0o1000 != 0) {
        (true, true) => b't',
        (false, true) => b'T',
        (true, false) => b'x',
        (false, false) => b'-',
    };
    String::from_utf8(s.to_vec()).unwrap()
}

#[derive(Default)]
struct LsIdCache {
    ancestors: Vec<(u64, u64)>,
    #[cfg(unix)]
    users: Vec<(u32, String)>,
    #[cfg(unix)]
    groups: Vec<(u32, String)>,
}

#[cfg(unix)]
static UNIX_ID_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(unix)]
impl LsIdCache {
    fn user(&mut self, uid: u32) -> String {
        if let Some((_, s)) = self.users.iter().find(|(k, _)| *k == uid) {
            return s.clone();
        }
        let name = {
            let _guard = UNIX_ID_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            unsafe {
                let pw = libc::getpwuid(uid as libc::uid_t);
                if !pw.is_null() && !(*pw).pw_name.is_null() {
                    std::ffi::CStr::from_ptr((*pw).pw_name).to_string_lossy().into_owned()
                } else {
                    uid.to_string()
                }
            }
        };
        self.users.push((uid, name.clone()));
        name
    }
    fn group(&mut self, gid: u32) -> String {
        if let Some((_, s)) = self.groups.iter().find(|(k, _)| *k == gid) {
            return s.clone();
        }
        let name = {
            let _guard = UNIX_ID_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            unsafe {
                let gr = libc::getgrgid(gid as libc::gid_t);
                if !gr.is_null() && !(*gr).gr_name.is_null() {
                    std::ffi::CStr::from_ptr((*gr).gr_name).to_string_lossy().into_owned()
                } else {
                    gid.to_string()
                }
            }
        };
        self.groups.push((gid, name.clone()));
        name
    }
}

struct LsEntry {
    name: String,
    path: PathBuf,
    ft: Option<fs::FileType>,
    meta: Option<fs::Metadata>,
    is_dir: bool,
    size: u64,
    mtime: SystemTime,
    stats: LsStats,
}

#[derive(Default)]
struct LsStats {
    inode: u64,
    links: u64,
    allocated: u64,
}

// MSYS reports allocated space in whole KiB, including small resident
// NTFS files. Round each FileStandardInfo result before summing or
// converting to 512-byte units. Keep zero allocations (e.g. sparse files).
#[cfg(windows)]
pub(super) fn win_allocated_bytes(allocated: i64) -> u64 {
    (allocated.max(0) as u64).div_ceil(1024) * 1024
}

impl LsEntry {
    fn load_stats(&mut self, opts: LsOpts) {
        if !(opts.inode || opts.long || opts.blocks) { return; }
        let Some(m) = &self.meta else { return };
        let s = &mut self.stats;
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            s.inode = m.ino();
            s.links = m.nlink();
            s.allocated = m.blocks().saturating_mul(512);
        }
        #[cfg(windows)]
        {
            use std::os::windows::io::AsRawHandle;
            use windows_sys::Win32::Storage::FileSystem::{GetFileInformationByHandleEx, FileStandardInfo, FILE_STANDARD_INFO};
            s.links = 1;
            s.allocated = m.len();
            if !opts.inode && !m.is_file() { return; }
            let Some(f) = open_for_id(&self.path, opts.deref) else { return };
            if opts.inode {
                if let Ok((_, ino, _)) = handle_id(&f) { s.inode = ino; }
            }
            if opts.blocks || opts.long {
                let mut info = FILE_STANDARD_INFO::default();
                // SAFETY: a live handle and a full, writable FILE_STANDARD_INFO.
                if unsafe { GetFileInformationByHandleEx(f.as_raw_handle(), FileStandardInfo,
                    std::ptr::from_mut(&mut info).cast(), std::mem::size_of_val(&info) as u32) } != 0
                {
                    s.links = info.NumberOfLinks as u64;
                    s.allocated = win_allocated_bytes(info.AllocationSize);
                }
            }
        }
    }
}

#[inline]
fn ls_needs_full_meta(opts: LsOpts) -> bool {
    if opts.color || opts.long || opts.inode || opts.blocks || matches!(opts.sort_by, LsSort::Time | LsSort::Size) {
        return true;
    }
    #[cfg(unix)]
    if matches!(opts.indicator, Indicator::FileType | Indicator::Classify) {
        return true;
    }
    false
}

#[inline]
fn ls_needs_ft(opts: LsOpts) -> bool {
    opts.recursive || opts.indicator != Indicator::None || opts.group_dirs_first || ls_needs_full_meta(opts)
}

// Measure the actual size strings once per listing. Retain link text too:
// Windows displays its byte length and we need the same text after " -> ".
struct LsLongFields {
    size: String,
    target: Option<String>,
}

impl LsLongFields {
    fn new(entry: &LsEntry, opts: LsOpts) -> Self {
        let target = if !opts.deref && entry.ft.is_some_and(|ft| ft.is_symlink()) {
            fs::read_link(&entry.path).ok().map(|t| link_display(&t))
        } else { None };
        let mut sz = entry.size;
        if path::IS_WIN {
            if let Some(t) = &target { sz = t.len() as u64; }
        }
        let size = if entry.meta.is_none() {
            if path::IS_WIN && (entry.name == "/dev/null" || entry.path.as_os_str().eq_ignore_ascii_case("NUL")) {
                "1, 3".into()
            } else {
                "?".into()
            }
        } else if let Some(human_size) = opts.human {
            human_size(sz)
        } else if opts.block_size.is_some() {
            opts.blocks_for(sz)
        } else {
            sz.to_string()
        };
        #[cfg(unix)]
        if let Some(m) = &entry.meta {
            use std::os::unix::fs::{FileTypeExt, MetadataExt};
            if m.file_type().is_char_device() || m.file_type().is_block_device() {
                let dev = m.rdev() as libc::dev_t;
                let size = format!("{}, {}", libc::major(dev), libc::minor(dev));
                return Self { size, target };
            }
        }
        Self { size, target }
    }
}

fn fmt_ls_entries(out: &mut String, entries: &[LsEntry], opts: LsOpts, time_fmt: Option<&str>,
                  tz_env: Option<&str>, now_secs: i64, ids: &mut LsIdCache) {
    let mut fields = Vec::new();
    let (mut width, mut link_width) = (0, 1);
    if opts.long {
        fields.reserve(entries.len());
        let mut links = 1;
        for entry in entries {
            let field = LsLongFields::new(entry, opts);
            width = width.max(field.size.len());
            links = links.max(entry.stats.links);
            fields.push(field);
        }
        link_width = links.ilog10() as usize + 1;
    }
    ls_layout(out, entries.len(), opts, |out, i| {
        fmt_ls_entry(out, &entries[i], opts, time_fmt, tz_env, now_secs, ids, fields.get(i), width, link_width);
    });
}

#[inline(never)]
#[allow(clippy::too_many_arguments)]
fn fmt_ls_entry(
    out: &mut String,
    entry: &LsEntry,
    opts: LsOpts,
    time_fmt: Option<&str>,
    tz_env: Option<&str>,
    now_secs: i64,
    ids: &mut LsIdCache,
    fields: Option<&LsLongFields>,
    width: usize,
    link_width: usize,
) {
    let (name, p) = (entry.name.as_str(), entry.path.as_path());
    let (cached_ft, cached_meta) = (entry.ft, entry.meta.as_ref());
    let unknown = opts.deref && cached_meta.is_none() && cached_ft.is_some_and(|ft| ft.is_symlink());
    if opts.inode {
        if unknown { out.push_str("? "); }
        else { let _ = write!(out, "{} ", entry.stats.inode); }
    }
    if opts.blocks {
        let allocated = entry.stats.allocated;
        if unknown {
            out.push_str("? ");
        } else if let Some(human_size) = opts.human {
            let _ = write!(out, "{} ", human_size(allocated));
        } else {
            let _ = write!(out, "{} ", opts.blocks_for(allocated));
        }
    }
    let mut fetched_meta: Option<fs::Metadata> = None;
    let suffix = if matches!(opts.indicator, Indicator::FileType | Indicator::Classify) {
        let ft = cached_meta.map(|m| m.file_type()).or(cached_ft).or_else(|| {
            fetched_meta = if opts.deref { fs::metadata(p).ok() } else { fs::symlink_metadata(p).ok() };
            fetched_meta.as_ref().map(|m| m.file_type())
        });
        match ft {
            Some(t) if t.is_symlink() => "@",
            Some(t) if t.is_dir() => "/",
            #[cfg(unix)]
            Some(t) if std::os::unix::fs::FileTypeExt::is_fifo(&t) => "|",
            #[cfg(unix)]
            Some(t) if std::os::unix::fs::FileTypeExt::is_socket(&t) => "=",
            Some(_) if opts.indicator == Indicator::FileType => "",
            Some(_) => {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    if cached_meta.is_none() && fetched_meta.is_none() {
                        fetched_meta = if opts.deref { fs::metadata(p).ok() } else { fs::symlink_metadata(p).ok() };
                    }
                    let m = cached_meta.or(fetched_meta.as_ref());
                    if m.is_some_and(|x| x.permissions().mode() & 0o111 != 0) { "*" } else { "" }
                }
                #[cfg(not(unix))]
                {
                    if is_win_exe(name) { "*" } else { "" }
                }
            }
            None => "",
        }
    } else if opts.indicator == Indicator::Slash {
        let is_d = cached_meta
            .map(|m| m.is_dir())
            .or_else(|| cached_ft.map(|t| t.is_dir()))
            .unwrap_or_else(|| {
                fetched_meta = if opts.deref { fs::metadata(p).ok() } else { fs::symlink_metadata(p).ok() };
                fetched_meta.as_ref().is_some_and(|m| m.is_dir())
            });
        if is_d { "/" } else { "" }
    } else {
        ""
    };
    let print_name = |out: &mut String| {
        let color = if !opts.color { "" } else {
            match cached_ft {
                Some(t) if t.is_dir() => "01;34",
                Some(t) if t.is_symlink() => "01;36",
                #[cfg(unix)]
                Some(t) if std::os::unix::fs::FileTypeExt::is_fifo(&t) => "40;33",
                #[cfg(unix)]
                Some(t) if std::os::unix::fs::FileTypeExt::is_socket(&t) => "01;35",
                #[cfg(unix)]
                Some(t) if t.is_file() && cached_meta.is_some_and(|m|
                    std::os::unix::fs::MetadataExt::mode(m) & 0o111 != 0) => "01;32",
                #[cfg(windows)]
                Some(t) if t.is_file() && is_win_exe(name) => "01;32",
                _ => "",
            }
        };
        if !color.is_empty() { let _ = write!(out, "\x1b[{}m", color); }
        push_ls_name(out, name, &opts);
        if !color.is_empty() { out.push_str("\x1b[0m"); }
        out.push_str(suffix);
    };
    let Some(fields) = fields else {
        print_name(out);
        return;
    };
    let _ = &ids;
    let m_ref = match cached_meta.or(fetched_meta.as_ref()) {
        Some(m) => Some(m),
        None => {
            // Only fall back to stat if caller did not already attempt it (when deref failed, cached_ft marks broken link).
            if cached_ft.is_none() {
                fetched_meta = if opts.deref { fs::metadata(p).ok() } else { fs::symlink_metadata(p).ok() };
            }
            fetched_meta.as_ref()
        }
    };
    let Some(m) = m_ref else {
        #[cfg(windows)]
        if name == "/dev/null" || p.as_os_str().eq_ignore_ascii_case("NUL") {
            let id = if opts.numeric_ids { "0" } else { "root" };
            out.push_str("crw-rw-rw- 1");
            if !opts.omit_owner { out.push(' '); out.push_str(id); }
            if !opts.omit_group { out.push(' '); out.push_str(id); }
            let _ = write!(out, " {:>width$} {:>12} ", fields.size, "Jan  1  1970");
            push_ls_name(out, name, &opts);
            out.push(opts.sep);
            return;
        }
        let tc = if cached_ft.is_some_and(|t| t.is_symlink())
            || fs::symlink_metadata(p).is_ok_and(|lm| lm.file_type().is_symlink())
        {
            'l'
        } else {
            '?'
        };
        let _ = write!(out, "{}????????? {:>link_width$}", tc, "?");
        if !opts.omit_owner { out.push_str(" ?"); }
        if !opts.omit_group { out.push_str(" ?"); }
        let time_width = if let Some(fmt) = time_fmt {
            sys_ops::format_date(fmt, 0, 0, 0, "UTC").len()
        } else {
            match opts.time_style {
                LsTimeStyle::Locale => 12, LsTimeStyle::FullIso => 35,
                LsTimeStyle::LongIso => 16, LsTimeStyle::Iso => 11,
            }
        };
        let _ = write!(out, " {:>width$} {:>time_width$} ", fields.size, "?");
        push_ls_name(out, name, &opts);
        out.push(opts.sep);
        return;
    };
    let ft = m.file_type();
    let ftype = if ft.is_symlink() { 'l' } else if ft.is_dir() { 'd' } else {
        #[cfg(unix)]
        {
            use std::os::unix::fs::FileTypeExt;
            if ft.is_fifo() { 'p' } else if ft.is_char_device() { 'c' }
            else if ft.is_block_device() { 'b' } else if ft.is_socket() { 's' } else { '-' }
        }
        #[cfg(not(unix))]
        { '-' }
    };
    #[cfg(unix)]
    let (perms, nlink, owner_s, group_s) = {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let ow = if opts.numeric_ids { m.uid().to_string() } else { ids.user(m.uid()) };
        let gr = if opts.numeric_ids { m.gid().to_string() } else { ids.group(m.gid()) };
        (format_unix_perms(m.permissions().mode()), m.nlink(), ow, gr)
    };
    #[cfg(not(unix))]
    let (perms, nlink, owner_s, group_s) = {
        let ro = m.permissions().readonly();
        let exe = is_win_exe(name);
        let s = if ft.is_symlink() {
            "rwxrwxrwx"
        } else if ft.is_dir() || exe {
            if ro { "r-xr-xr-x" } else { "rwxr-xr-x" }
        } else if ro {
            "r--r--r--"
        } else {
            "rw-r--r--"
        };
        let id = if opts.numeric_ids { "0" } else { "user" };
        (s, entry.stats.links, id, id)
    };
    let (mtime, mtime_ns) = systime_to_epoch(ls_time_of(&m, opts.time_kind));
    let (tz_off, tz_name, _) = sys_ops::resolve_tz_at(tz_env, false, mtime);
    let recent = (now_secs - mtime).abs() <= 180 * 86400;
    let _ = write!(out, "{}{} {:>link_width$}", ftype, perms, nlink);
    if !opts.omit_owner { out.push(' '); out.push_str(&owner_s); }
    if !opts.omit_group { out.push(' '); out.push_str(&group_s); }
    let _ = write!(out, " {:>width$}", fields.size);
    if let Some(fmt) = time_fmt {
        let chosen = match fmt.split_once('\n') {
            Some((old_f, rec_f)) => if recent { rec_f } else { old_f },
            None => fmt,
        };
        out.push(' ');
        out.push_str(&sys_ops::format_date(chosen, mtime, mtime_ns, tz_off, &tz_name));
        out.push(' ');
    } else {
        match opts.time_style {
            LsTimeStyle::FullIso => {
                out.push(' ');
                out.push_str(&sys_ops::format_date(FULL_ISO_TIME, mtime, mtime_ns, tz_off, &tz_name));
                out.push(' ');
            }
            LsTimeStyle::LongIso => {
                out.push(' ');
                out.push_str(&sys_ops::format_date(LONG_ISO_TIME, mtime, mtime_ns, tz_off, &tz_name));
                out.push(' ');
            }
            LsTimeStyle::Iso => {
                out.push(' ');
                let f = if recent { "%m-%d %H:%M" } else { "%Y-%m-%d " };
                out.push_str(&sys_ops::format_date(f, mtime, mtime_ns, tz_off, &tz_name));
                out.push(' ');
            }
            LsTimeStyle::Locale => {
                let local = mtime + tz_off;
                let days = local.div_euclid(86400);
                let rem = local.rem_euclid(86400);
                let (yr, mo, d) = sys_ops::civil_from_days(days);
                let h = rem / 3600;
                let mi = (rem % 3600) / 60;
                const MON: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
                if !recent {
                    let _ = write!(out, " {} {:2} {:>5} ", MON[(mo - 1) as usize], d, yr);
                } else {
                    let _ = write!(out, " {} {:2} {:02}:{:02} ", MON[(mo - 1) as usize], d, h, mi);
                }
            }
        }
    }
    print_name(out);
    if let Some(disp) = &fields.target {
        out.push_str(" -> ");
        push_ls_name(out, disp, &opts);
    }
    out.push(opts.sep);
}

#[inline(never)]
fn sort_ls_entries(entries: &mut [LsEntry], opts: LsOpts) {
    if opts.sort_by == LsSort::None {
        return;
    }
    crate::applets::sort_cold(entries, |a, b| {
        if opts.group_dirs_first && a.is_dir != b.is_dir {
            return b.is_dir.cmp(&a.is_dir);
        }
        let ord = match opts.sort_by {
            LsSort::Time => b.mtime.cmp(&a.mtime).then_with(|| a.name.cmp(&b.name)),
            LsSort::Size => b.size.cmp(&a.size).then_with(|| a.name.cmp(&b.name)),
            LsSort::Width => ls_name_width(&a.name, opts).cmp(&ls_name_width(&b.name, opts)).then_with(|| a.name.cmp(&b.name)),
            LsSort::Version => crate::applets::text::cmp_file_version(a.name.as_bytes(), b.name.as_bytes()),
            LsSort::Ext => ext_of(&a.name).cmp(ext_of(&b.name)).then_with(|| a.name.cmp(&b.name)),
            LsSort::Default | LsSort::Name | LsSort::None => a.name.cmp(&b.name),
        };
        if opts.reverse { ord.reverse() } else { ord }
    });
}

#[inline(never)]
fn sort_ls_names(names: &mut [String], opts: LsOpts) {
    match opts.sort_by {
        LsSort::None => return,
        LsSort::Default | LsSort::Name => {
            crate::applets::sort_strs(names);
            if opts.reverse {
                names.reverse();
            }
            return;
        }
        _ => {}
    }
    crate::applets::sort_cold(names, |a, b| {
        let ord = match opts.sort_by {
            LsSort::Version => crate::applets::text::cmp_file_version(a.as_bytes(), b.as_bytes()),
            LsSort::Ext => ext_of(a).cmp(ext_of(b)).then_with(|| a.cmp(b)),
            LsSort::Width => ls_name_width(a, opts).cmp(&ls_name_width(b, opts)).then_with(|| a.cmp(b)),
            _ => a.cmp(b),
        };
        if opts.reverse { ord.reverse() } else { ord }
    });
}

fn ls_name_width(name: &str, opts: LsOpts) -> usize {
    let mut quoted = String::new();
    let text = if opts.quote == LsQuote::Literal && !opts.hide_control {
        name
    } else {
        push_ls_name(&mut quoted, name, &opts);
        &quoted
    };
    if opts.c_locale {
        text.bytes().filter(|b| (b' '..=b'~').contains(b)).count()
    } else {
        ls_display_width(text, LsOpts { color: false, ..opts })
    }
}

fn ls_display_width(s: &str, opts: LsOpts) -> usize {
    let mut width = 0;
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if opts.color && c == '\x1b' && chars.as_str().starts_with('[') {
            chars.by_ref().take_while(|&ch| ch != 'm').for_each(drop);
        } else if c == crate::shell::RAW_BYTE_ESC {
            if let Some(ch) = chars.next() { width += if opts.c_locale { ch.len_utf8() } else { 1 }; }
        } else if c > crate::shell::RAW_BYTE_ESC {
            width += 1;
        } else if opts.c_locale {
            width += c.len_utf8();
        } else {
            width += super::text::char_display_width(c) as usize;
        }
    }
    width
}

fn ls_layout(out: &mut String, count: usize, opts: LsOpts, mut render: impl FnMut(&mut String, usize)) {
    if count == 0 { return; }
    if opts.long || opts.layout == '1' {
        for i in 0..count {
            render(out, i);
            if !opts.long { out.push(opts.sep); }
        }
        return;
    }
    let mut cells = Vec::with_capacity(count);
    for i in 0..count {
        let mut s = String::new();
        render(&mut s, i);
        let width = ls_display_width(&s, opts);
        cells.push((s, width));
    }
    if opts.layout == 'm' {
        let mut col = 0;
        for (i, (name, width)) in cells.iter().enumerate() {
            if i > 0 {
                out.push(',');
                if opts.width > 0 && col + 2 + width + usize::from(i + 1 < count) > opts.width {
                    out.push(opts.sep);
                    col = 0;
                } else {
                    out.push(' ');
                    col += 2;
                }
            }
            out.push_str(name);
            col += width;
        }
        out.push(opts.sep);
        return;
    }
    let vertical = opts.layout == 'C';
    let mut columns = if opts.width == 0 { count } else { count.min(opts.width / 3 + 1) };
    let mut widths = Vec::new();
    let rows = loop {
        let rows = count.div_ceil(columns);
        if vertical { columns = count.div_ceil(rows); }
        widths.clear();
        widths.resize(columns, 0);
        for (i, &(_, width)) in cells.iter().enumerate() {
            let c = if vertical { i / rows } else { i % columns };
            widths[c] = widths[c].max(width);
        }
        let used = widths.iter().sum::<usize>() + 2 * (columns - 1);
        // Prefer a balanced across layout when using the last column
        // would fill the margin without reducing the number of rows.
        if columns == 1 || opts.width == 0 || used < opts.width
            || (used == opts.width && (vertical || count.div_ceil(columns - 1) > rows))
        {
            break rows;
        }
        columns -= 1;
    };
    for row in 0..rows {
        let mut pos = 0;
        let mut start = 0;
        for (col, width) in widths.iter().enumerate() {
            let index = if vertical { col * rows + row } else { row * columns + col };
            let Some((name, n)) = cells.get(index) else { break };
            while pos < start {
                let next_tab = (pos / 8 + 1) * 8;
                if !opts.color && next_tab <= start && next_tab > pos + 1 {
                    out.push('\t');
                    pos = next_tab;
                } else {
                    out.push(' ');
                    pos += 1;
                }
            }
            out.push_str(name);
            pos += n;
            start += width + 2;
        }
        out.push(opts.sep);
    }
}

#[allow(clippy::too_many_arguments)]
fn list_dir(disp: &str, p: &Path, operand: bool, opts: LsOpts, time_fmt: Option<&str>, tz_env: Option<&str>, ignores: &[crate::pattern::Pattern], show_hdr: bool, first: &mut bool, out: &mut String, io: &Io, now_secs: i64, ids: &mut LsIdCache) -> i32 {
    let rd = match fs::read_dir(p) {
        Ok(r) => r,
        Err(e) => {
            err_act(io, "ls: cannot open directory", disp, &e);
            return if operand { 2 } else { 1 };
        }
    };
    let is_ignored = |name: &str| (opts.ignore_backups && name.ends_with('~'))
        || ignores.iter().any(|pat| (!name.starts_with('.') || pat.explicit_dot()) && pat.matches(name));
    // Fast path: plain name-only listing needs zero per-entry metadata syscalls and zero PathBuf allocations.
    if !ls_needs_ft(opts) {
        let mut names: Vec<String> = Vec::new();
        if opts.all {
            if !is_ignored(".") { names.push(".".into()); }
            if !is_ignored("..") { names.push("..".into()); }
        }
        for ent in rd.flatten() {
            let name = path::disk_name(&ent.file_name()).into_owned();
            if !opts.all && !opts.almost_all && name.starts_with('.') {
                continue;
            }
            if is_ignored(&name) {
                continue;
            }
            names.push(name);
        }
        sort_ls_names(&mut names, opts);
        if show_hdr {
            if !*first {
                out.push('\n');
            }
            push_ls_name(out, disp, &opts);
            out.push_str(":\n");
        }
        *first = false;
        let est: usize = names.iter().map(|s| s.len() + 2).sum();
        out.reserve(est);
        ls_layout(out, names.len(), opts, |out, i| push_ls_name(out, &names[i], &opts));
        return 0;
    }

    let need_meta = ls_needs_full_meta(opts);
    // Track only the active chain. Distinct sibling aliases of a directory
    // are legitimate operands, while following a link to a parent is a loop.
    if opts.recursive && opts.deref {
        let Some((dev, ino, _)) = file_id_nlink(p, true) else {
            io.errf(format_args!("ls: cannot identify directory '{}'\n", disp));
            return 2;
        };
        if ids.ancestors.contains(&(dev, ino)) {
            io.errf(format_args!("ls: {}: not listing already-listed directory\n", disp));
            return 2;
        }
        ids.ancestors.push((dev, ino));
    }
    let mut st = 0;
    let mut entries: Vec<LsEntry> = Vec::new();
    if opts.all && !is_ignored(".") {
        let dot_m = fs::metadata(p).ok();
        let dot_ft = dot_m.as_ref().map(|x| x.file_type());
        let dot_mt = dot_m.as_ref().map(|x| ls_time_of(x, opts.time_kind)).unwrap_or(UNIX_EPOCH);
        let dot_sz = dot_m.as_ref().map(|x| x.len()).unwrap_or(0);
        entries.push(LsEntry { name: ".".into(), path: p.to_path_buf(), ft: dot_ft, meta: dot_m, is_dir: true, size: dot_sz, mtime: dot_mt, stats: LsStats::default() });
    }
    if opts.all && !is_ignored("..") {
        let pp = p.join("..");
        let pdot_m = fs::metadata(&pp).ok();
        let pdot_ft = pdot_m.as_ref().map(|x| x.file_type());
        let pdot_mt = pdot_m.as_ref().map(|x| ls_time_of(x, opts.time_kind)).unwrap_or(UNIX_EPOCH);
        let pdot_sz = pdot_m.as_ref().map(|x| x.len()).unwrap_or(0);
        entries.push(LsEntry { name: "..".into(), path: pp, ft: pdot_ft, meta: pdot_m, is_dir: true, size: pdot_sz, mtime: pdot_mt, stats: LsStats::default() });
    }
    for ent in rd.flatten() {
        let name = path::disk_name(&ent.file_name()).into_owned();
        if !opts.all && !opts.almost_all && name.starts_with('.') {
            continue;
        }
        if is_ignored(&name) {
            continue;
        }
        // DirEntry::file_type() reads FindNextFileW attributes on Windows and d_type on Unix (zero extra syscalls).
        let raw_ft = ent.file_type().ok();
        let is_sym = raw_ft.is_some_and(|t| t.is_symlink());
        let need_path = opts.recursive || opts.deref || need_meta || raw_ft.is_none() || is_sym;
        let ep = if need_path { path::win_verbatim_if_trailing(ent.path()) } else { PathBuf::new() };
        let (ft, meta) = if opts.deref {
            if is_sym || raw_ft.is_none() || (cfg!(not(windows)) && need_meta) {
                match fs::metadata(&ep) {
                    Ok(m) => (Some(m.file_type()), Some(m)),
                    Err(e) => {
                        let full = join_disp(disp, &name);
                        err_act(io, "ls: cannot access", &full, &e);
                        st = st.max(1);
                        (raw_ft, None)
                    }
                }
            } else if need_meta {
                // Windows non-symlink: DirEntry::metadata() reads cached WIN32_FIND_DATAW (zero extra syscalls).
                let m = ent.metadata().ok();
                (m.as_ref().map(|x| x.file_type()).or(raw_ft), m)
            } else {
                (raw_ft, None)
            }
        } else if need_meta {
            #[cfg(windows)]
            let m = if raw_ft.is_some_and(|t| !t.is_symlink()) {
                ent.metadata().ok()
            } else {
                fs::symlink_metadata(&ep).ok()
            };
            #[cfg(not(windows))]
            let m = fs::symlink_metadata(&ep).ok();
            (m.as_ref().map(|x| x.file_type()).or(raw_ft), m)
        } else {
            (raw_ft, None)
        };
        let is_dir = ft.is_some_and(|t| t.is_dir()) || (opts.group_dirs_first && is_sym && ep.is_dir());
        let size = meta.as_ref().map(|x| x.len()).unwrap_or(0);
        let mtime = if opts.sort_by == LsSort::Time {
            meta.as_ref().map(|x| ls_time_of(x, opts.time_kind)).unwrap_or(UNIX_EPOCH)
        } else {
            UNIX_EPOCH
        };
        entries.push(LsEntry { name, path: ep, ft, meta, is_dir, size, mtime, stats: LsStats::default() });
    }
    sort_ls_entries(&mut entries, opts);
    if show_hdr || opts.recursive {
        if !*first {
            out.push('\n');
        }
        *first = false;
        push_ls_name(out, disp, &opts);
        out.push_str(":\n");
    } else {
        *first = false;
    }
    for e in &mut entries {
        e.load_stats(opts);
    }
    if opts.long || opts.blocks {
        let allocated = entries.iter().fold(0u64, |n, e| n.saturating_add(e.stats.allocated));
        if let Some(human_size) = opts.human {
            let _ = write!(out, "total {}", human_size(allocated));
        } else {
            let _ = write!(out, "total {}", opts.blocks_for(allocated));
        }
        out.push(opts.sep);
    }
    fmt_ls_entries(out, &entries, opts, time_fmt, tz_env, now_secs, ids);
    if opts.recursive {
        for e in &entries {
            if e.ft.is_some_and(|ft| ft.is_dir()) && e.name != "." && e.name != ".." {
                let sub_disp = join_disp(disp, &e.name);
                let r = list_dir(&sub_disp, &e.path, false, opts, time_fmt, tz_env, ignores, true, first, out, io, now_secs, ids);
                if r > st { st = r; }
            }
        }
        if opts.deref { ids.ancestors.pop(); }
    }
    st
}

#[inline(never)]
pub fn ls_with_ctx(args: &[String], io: &Io, cwd: &Path, ctx: Option<&str>) -> i32 {
    let ctx = ctx.unwrap_or_default();
    let (flags, tz) = ctx.split_once('\0').unwrap_or((ctx, ""));
    let tz_env = (!tz.is_empty()).then_some(tz);
    let posix_blocks = flags.contains('P');
    let mut opts = LsOpts {
        ignore_backups: false, sep: '\n', c_locale: flags.contains('C'),
        all: false, almost_all: false, long: false, layout: '1', width: 80, color: false,
        deref_args: false, block_size: None, block_unit: "", quote: LsQuote::Literal, hide_control: false,
        omit_owner: false, omit_group: false, inode: false, blocks: false,
        numeric_ids: false, deref: false, recursive: false, reverse: false,
        sort_by: LsSort::Default, time_kind: 'm', time_style: LsTimeStyle::Locale,
        human: None, dir_only: false,
        indicator: Indicator::None, group_dirs_first: false, posix_blocks,
    };
    let mut width_override = None;
    let mut time_style = None;
    let mut ignore_pats: Vec<String> = Vec::new();
    let mut hide_pats: Vec<String> = Vec::new();
    let mut targets = Vec::new();
    let mut done = false;
    let mut idx = 0;
    while idx < args.len() {
        let a = &args[idx];
        if !done && a == "--" {
            done = true;
        } else if !done && a.starts_with('-') && a.len() > 1 {
            match a.as_str() {
                "--all" => opts.all = true,
                "--almost-all" => { opts.almost_all = true; opts.all = false; }
                "--inode" => opts.inode = true,
                "--size" => opts.blocks = true,
                "--ignore-backups" => opts.ignore_backups = true,
                "--zero" => {
                    opts.sep = '\0';
                    opts.layout = '1';
                    opts.quote = LsQuote::Literal;
                    opts.hide_control = false;
                }
                "--hide-control-chars" => opts.hide_control = true,
                "--show-control-chars" => opts.hide_control = false,
                "--recursive" => opts.recursive = true,
                "--reverse" => opts.reverse = true,
                "--human-readable" => opts.human = Some(human_size),
                "--si" => opts.human = Some(human_size_si),
                "--file-type" => opts.indicator = Indicator::FileType,
                s if s == "--sort" || s.starts_with("--sort=") => {
                    let v = if let Some(v) = s.strip_prefix("--sort=") { v } else {
                        idx += 1;
                        let Some(v) = args.get(idx) else { crate::applets::err_opt_arg(io, "ls", "--sort"); return 2; };
                        v
                    };
                    opts.sort_by = match v {
                        "none" => LsSort::None,
                        "name" => LsSort::Name,
                        "time" => LsSort::Time,
                        "size" => LsSort::Size,
                        v if !v.is_empty() && "width".starts_with(v) => LsSort::Width,
                        "version" => LsSort::Version,
                        "extension" => LsSort::Ext,
                        _ => { crate::applets::err_arg_for(io, "ls", v, "--sort"); return 2; }
                    };
                }
                "--directory" => opts.dir_only = true,
                "--classify" => opts.indicator = Indicator::Classify,
                s if s.starts_with("--classify=") => {
                    let v = &s["--classify=".len()..];
                    let enabled = match v {
                        "always" | "yes" | "force" => true,
                        "never" | "no" | "none" => false,
                        "auto" | "tty" | "if-tty" => io.fds[1].as_deref().is_some_and(std::io::IsTerminal::is_terminal),
                        _ => { crate::applets::err_arg_for(io, "ls", v, "--classify"); return 2; }
                    };
                    opts.indicator = if enabled { Indicator::Classify } else { Indicator::None };
                }
                "--dereference" => opts.deref = true,
                "--literal" => opts.quote = LsQuote::Literal,
                "--quote-name" => opts.quote = LsQuote::C,
                "--escape" => opts.quote = LsQuote::Escape,
                "--numeric-uid-gid" => { opts.long = true; opts.numeric_ids = true; }
                "--group-directories-first" => opts.group_dirs_first = true,
                "--ignore" => {
                    idx += 1;
                    let Some(v) = args.get(idx) else { crate::applets::err_opt_arg(io, "ls", "--ignore"); return 2; };
                    ignore_pats.push(v.clone());
                }
                s if s.starts_with("--ignore=") => ignore_pats.push(s[9..].to_string()),
                "--hide" => {
                    idx += 1;
                    let Some(v) = args.get(idx) else { crate::applets::err_opt_arg(io, "ls", "--hide"); return 2; };
                    hide_pats.push(v.clone());
                }
                s if s.starts_with("--hide=") => hide_pats.push(s[7..].to_string()),
                "--color=never" => opts.color = false,
                "--color=auto" => opts.color = io.fds[1].as_deref().is_some_and(std::io::IsTerminal::is_terminal),
                "--color" | "--color=always" => opts.color = true,
                "--dereference-command-line" => { opts.deref_args = true; opts.deref = false; }
                "--kibibytes" => opts.posix_blocks = false,
                s if s == "--width" || s.starts_with("--width=")
                    || s == "--format" || s.starts_with("--format=")
                    || s == "--time" || s.starts_with("--time=")
                    || s == "--block-size" || s.starts_with("--block-size=") => {
                    let (opt, v) = if let Some(pair) = s.split_once('=') { pair } else {
                        idx += 1;
                        let Some(v) = args.get(idx) else { crate::applets::err_opt_arg(io, "ls", s); return 2 };
                        (s, v.as_str())
                    };
                    match opt {
                        "--format" => {
                            let formats = [
                                ("single-column", '1'), ("vertical", 'C'), ("commas", 'm'),
                                ("across", 'x'), ("horizontal", 'x'), ("long", 'l'), ("verbose", 'l'),
                            ];
                            let mut choices = formats.iter().filter(|(name, _)| name.starts_with(v));
                            let Some(&(_, layout)) = choices.next() else {
                                crate::applets::err_arg_for(io, "ls", v, opt);
                                return 2;
                            };
                            if choices.next().is_some() {
                                io.errf(format_args!("ls: ambiguous argument '{}' for '--format'\n", v));
                                return 2;
                            }
                            opts.long = layout == 'l';
                            opts.layout = if opts.long { '1' } else { layout };
                        }
                        "--width" => {
                            let Ok(width) = v.parse() else { crate::applets::err_arg_for(io, "ls", v, opt); return 2 };
                            width_override = Some(width);
                        }
                        "--time" => {
                            let Some(kind) = file_time_kind(v) else { crate::applets::err_arg_for(io, "ls", v, opt); return 2 };
                            opts.time_kind = kind;
                        }
                        _ => {
                            let Some(size) = parse_block_size(v) else { crate::applets::err_arg_for(io, "ls", v, opt); return 2 };
                            opts.human = None;
                            opts.block_size = Some(size);
                            opts.block_unit = match v {
                                "KB" | "kB" => "kB",
                                "k" => "K",
                                _ => ["K", "M", "G", "T", "P", "E", "MB", "GB", "TB", "PB", "EB",
                                      "KiB", "MiB", "GiB", "TiB", "PiB", "EiB"]
                                    .into_iter().find(|&unit| unit == v).unwrap_or(""),
                            };
                        }
                    }
                }
                s if s.starts_with("--color=") => {
                    crate::applets::err_arg_for(io, "ls", &(&s[8..]), "--color");
                    return 2;
                }
                "--full-time" => {
                    opts.long = true;
                    opts.layout = '1';
                    time_style = Some("full-iso");
                }
                "--time-style" => {
                    idx += 1;
                    let Some(v) = args.get(idx) else { crate::applets::err_opt_arg(io, "ls", "--time-style"); return 2; };
                    time_style = Some(v.as_str());
                }
                s if s.starts_with("--time-style=") => {
                    time_style = s.strip_prefix("--time-style=");
                }
                s if s == "--quoting-style" || s.starts_with("--quoting-style=")
                    || s == "--indicator-style" || s.starts_with("--indicator-style=") => {
                    let (opt, v) = if let Some(pair) = s.split_once('=') { pair } else {
                        idx += 1;
                        let Some(v) = args.get(idx) else { crate::applets::err_opt_arg(io, "ls", s); return 2; };
                        (s, v.as_str())
                    };
                    if opt == "--indicator-style" {
                        opts.indicator = match v {
                            "none" => Indicator::None,
                            "slash" => Indicator::Slash,
                            "file-type" => Indicator::FileType,
                            "classify" => Indicator::Classify,
                            _ => { crate::applets::err_arg_for(io, "ls", v, opt); return 2; }
                        };
                    } else {
                        opts.quote = match v {
                            "literal" => LsQuote::Literal,
                            "locale" => LsQuote::Locale,
                            "clocale" if !opts.c_locale => LsQuote::Locale,
                            "clocale" | "c" => LsQuote::C,
                            "c-maybe" => LsQuote::CMaybe,
                            "escape" => LsQuote::Escape,
                            "shell" | "shell-always" | "shell-escape" | "shell-escape-always" =>
                                LsQuote::Shell { always: v.ends_with("-always"), escape: v.contains("-escape") },
                            _ => { crate::applets::err_arg_for(io, "ls", v, opt); return 2; }
                        };
                    }
                }
                s if !s.starts_with("--") => {
                    let cs: Vec<char> = s[1..].chars().collect();
                    let mut ci = 0;
                    while ci < cs.len() {
                        let c = cs[ci];
                        match c {
                            'a' => opts.all = true,
                            'A' => { opts.almost_all = true; opts.all = false; }
                            'i' => opts.inode = true,
                            's' => opts.blocks = true,
                            'B' => opts.ignore_backups = true,
                            'l' => { opts.long = true; opts.layout = '1'; }
                            'm' => { opts.layout = 'm'; opts.long = false; }
                            'N' => opts.quote = LsQuote::Literal,
                            'Q' => opts.quote = LsQuote::C,
                            'b' => opts.quote = LsQuote::Escape,
                            'g' => { opts.long = true; opts.layout = '1'; opts.omit_owner = true; }
                            'o' => { opts.long = true; opts.layout = '1'; opts.omit_group = true; }
                            'n' => { opts.long = true; opts.layout = '1'; opts.numeric_ids = true; }
                            'G' => opts.omit_group = true,
                            'L' => opts.deref = true,
                            '1' => opts.layout = '1',
                            'v' => opts.sort_by = LsSort::Version,
                            'X' => opts.sort_by = LsSort::Ext,
                            'u' => opts.time_kind = 'u',
                            'c' => opts.time_kind = 'c',
                            'R' => opts.recursive = true,
                            'r' => opts.reverse = true,
                            't' => opts.sort_by = LsSort::Time,
                            'S' => opts.sort_by = LsSort::Size,
                            'U' => opts.sort_by = LsSort::None,
                            'f' => {
                                opts.sort_by = LsSort::None;
                                opts.all = true;
                                opts.long = false;
                                opts.blocks = false;
                                opts.color = false;
                            }
                            'h' => opts.human = Some(human_size),
                            'd' => opts.dir_only = true,
                            'F' => opts.indicator = Indicator::Classify,
                            'p' => opts.indicator = Indicator::Slash,
                            'I' => {
                                let v: String = if ci + 1 < cs.len() {
                                    cs[ci + 1..].iter().collect()
                                } else {
                                    idx += 1;
                                    match args.get(idx) {
                                        Some(x) => x.clone(),
                                        None => { crate::applets::err_opt_arg(io, "ls", "-I"); return 2; }
                                    }
                                };
                                ignore_pats.push(v);
                                break;
                            }
                            'C' | 'x' => { opts.layout = c; opts.long = false; }
                            'H' => { opts.deref_args = true; opts.deref = false; }
                            'k' => opts.posix_blocks = false,
                            'w' => {
                                let v: String = if ci + 1 < cs.len() {
                                    cs[ci + 1..].iter().collect()
                                } else {
                                    idx += 1;
                                    let Some(v) = args.get(idx) else { crate::applets::err_opt_arg(io, "ls", "-w"); return 2 };
                                    v.clone()
                                };
                                let Ok(width) = v.parse() else { crate::applets::err_arg_for(io, "ls", &v, "-w"); return 2 };
                                width_override = Some(width);
                                break;
                            }
                            'q' => opts.hide_control = true,
                            _ => {
                                crate::applets::err_invalid_opt(io, "ls", c);
                                return 2;
                            }
                        }
                        ci += 1;
                    }
                }
                _ => {
                    crate::applets::err_unrec_opt(io, "ls", a);
                    return 2;
                }
            }
        } else {
            targets.push(a.clone());
        }
        idx += 1;
    }
    if !opts.long && opts.layout != '1' {
        opts.width = width_override.or_else(|| {
            std::env::var("COLUMNS").ok()?.parse().ok().filter(|&w| w > 0)
        }).unwrap_or(opts.width);
    }
    let mut time_fmt = None;
    if let Some(v) = time_style {
        let Some((style, fmt)) = parse_ls_time_style(v) else {
            crate::applets::err_arg_for(io, "ls", v, "--time-style");
            return 2;
        };
        opts.time_style = style;
        time_fmt = fmt;
    }
    let mut compiled_ignores: Vec<crate::pattern::Pattern> = ignore_pats.iter().map(|p| crate::pattern::compile_fnmatch(p)).collect();
    if !opts.all && !opts.almost_all {
        compiled_ignores.extend(hide_pats.iter().map(|p| crate::pattern::compile_str(p)));
    }
    if opts.sort_by == LsSort::Default {
        opts.sort_by = if !opts.long && matches!(opts.time_kind, 'u' | 'c') {
            LsSort::Time
        } else {
            LsSort::Name
        };
    }
    if targets.is_empty() {
        targets.push(".".into());
    }
    let now_secs = SystemTime::now().duration_since(UNIX_EPOCH).ok().map(|d| d.as_secs() as i64).unwrap_or(0);
    let multi = targets.len() > 1;
    let mut out = String::new();
    let mut st = 0;
    let mut files: Vec<LsEntry> = Vec::new();
    let mut dirs: Vec<LsEntry> = Vec::new();
    for t in &targets {
        let p = path::resolve(cwd, t);
        #[cfg(windows)]
        if t == "/dev/null" || p.as_os_str().eq_ignore_ascii_case("NUL") {
            files.push(LsEntry {
                name: t.clone(),
                path: p,
                ft: None,
                meta: None,
                is_dir: false,
                size: 0,
                mtime: UNIX_EPOCH,
                stats: LsStats::default(),
            });
            continue;
        }
        let trailing_slash = t.ends_with('/') || (cfg!(windows) && t.ends_with('\\'));
        let mres = if opts.deref || opts.deref_args || trailing_slash {
            fs::metadata(&p)
        } else {
            fs::symlink_metadata(&p)
        };
        match mres {
            Err(e) => {
                err_act(io, "ls: cannot access", t, &e);
                st = 2;
            }
            Ok(m) => {
                let follow_dir = opts.deref || trailing_slash || !(opts.long || matches!(opts.indicator, Indicator::FileType | Indicator::Classify) || opts.dir_only);
                let is_dir = if m.file_type().is_symlink() {
                    follow_dir && fs::metadata(&p).map(|x| x.is_dir()).unwrap_or(false)
                } else {
                    m.is_dir()
                };
                let ft = Some(m.file_type());
                let size = m.len();
                let mtime = ls_time_of(&m, opts.time_kind);
                let grouped = is_dir || (opts.group_dirs_first && m.is_symlink() && p.is_dir());
                let mut ent = LsEntry { name: t.clone(), path: p, ft, meta: Some(m), is_dir: grouped, size, mtime, stats: LsStats::default() };
                if is_dir && !opts.dir_only {
                    dirs.push(ent);
                } else {
                    ent.load_stats(LsOpts { deref: opts.deref || opts.deref_args, ..opts });
                    files.push(ent);
                }
            }
        }
    }
    sort_ls_entries(&mut files, opts);
    sort_ls_entries(&mut dirs, opts);
    let mut first = true;
    let mut ids = LsIdCache::default();
    if !files.is_empty() {
        fmt_ls_entries(&mut out, &files, opts, time_fmt.as_deref(), tz_env, now_secs, &mut ids);
        first = false;
    }
    for e in &dirs {
        let r = list_dir(&e.name, &e.path, true, opts, time_fmt.as_deref(), tz_env, &compiled_ignores, multi || !files.is_empty(), &mut first, &mut out, io, now_secs, &mut ids);
        if r > st { st = r; }
    }
    write_text(io, "ls", &out, st, 2)
}

// ========================================================================= realpath

#[inline(never)]
fn lexical_abs(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::Prefix(pr) => out.push(pr.as_os_str()),
            Component::RootDir => out.push(c.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => { out.pop(); }
            Component::Normal(n) => out.push(n),
        }
    }
    out
}

#[inline(never)]
fn rel_path(from: &Path, to: &Path) -> Option<PathBuf> {
    let f: Vec<Component> = from.components().collect();
    let t: Vec<Component> = to.components().collect();
    if f.first() != t.first() {
        return None;
    }
    let mut common = 0;
    while common < f.len() && common < t.len() && f[common] == t[common] {
        common += 1;
    }
    let mut res = PathBuf::new();
    for _ in common..f.len() {
        res.push("..");
    }
    for c in &t[common..] {
        res.push(c.as_os_str());
    }
    if res.as_os_str().is_empty() {
        res.push(".");
    }
    Some(res)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CanonMode {
    AllButLast,
    Existing,
    Missing,
}

fn push_path_comps(p: &Path, resolved: &mut PathBuf, stack: &mut Vec<std::ffi::OsString>, reset_root: bool) {
    let base = stack.len();
    if reset_root {
        resolved.clear();
    }
    for c in p.components() {
        match c {
            Component::Prefix(pr) if reset_root => resolved.push(pr.as_os_str()),
            Component::RootDir if reset_root => resolved.push(c.as_os_str()),
            Component::ParentDir => stack.push("..".into()),
            Component::Normal(n) => stack.push(n.to_os_string()),
            _ => {}
        }
    }
    stack[base..].reverse();
}

fn ends_with_dot_comp(s: &str) -> bool {
    let t = s.trim_end_matches(|c| c == '/' || (cfg!(windows) && c == '\\'));
    t == "." || t.ends_with("/.") || (cfg!(windows) && t.ends_with("\\."))
}

#[inline(never)]
fn logical_abs_checked(abs: &Path, trailing_slash: bool, trailing_dot: bool, mode: CanonMode, no_symlinks: bool) -> Result<PathBuf, std::io::Error> {
    let mut cur = PathBuf::new();
    for c in abs.components() {
        match c {
            std::path::Component::Prefix(p) => cur.push(p.as_os_str()),
            std::path::Component::RootDir => cur.push(c.as_os_str()),
            std::path::Component::CurDir => {
                if no_symlinks && mode != CanonMode::Missing {
                    if let Ok(m) = fs::metadata(&cur) {
                        if !m.is_dir() {
                            return Err(std::io::Error::new(std::io::ErrorKind::Other, "Not a directory"));
                        }
                    }
                }
            }
            std::path::Component::ParentDir => {
                if mode != CanonMode::Missing {
                    let m = fs::metadata(&cur)?;
                    if !m.is_dir() {
                        return Err(std::io::Error::new(std::io::ErrorKind::Other, "Not a directory"));
                    }
                }
                cur.pop();
            }
            std::path::Component::Normal(n) => {
                if no_symlinks && mode != CanonMode::Missing {
                    if let Ok(m) = fs::metadata(&cur) {
                        if !m.is_dir() {
                            return Err(std::io::Error::new(std::io::ErrorKind::Other, "Not a directory"));
                        }
                    }
                }
                cur.push(n);
            }
        }
    }
    if no_symlinks && mode != CanonMode::Missing {
        match fs::metadata(&cur) {
            Ok(m) => {
                if (trailing_slash || trailing_dot) && !m.is_dir() {
                    return Err(std::io::Error::new(std::io::ErrorKind::Other, "Not a directory"));
                }
            }
            Err(e) => {
                if mode == CanonMode::Existing || trailing_dot || e.kind() != std::io::ErrorKind::NotFound {
                    return Err(e);
                }
            }
        }
    }
    Ok(cur)
}

#[inline(never)]
fn realpath_resolve(s: &str, cwd: &Path, mode: CanonMode, no_symlinks: bool, logical: bool) -> Result<PathBuf, std::io::Error> {
    if s.is_empty() {
        return Err(std::io::Error::from(std::io::ErrorKind::NotFound));
    }
    let trailing_slash = s.ends_with('/') || (cfg!(windows) && s.ends_with('\\'));
    let trailing_dot = ends_with_dot_comp(s);
    let abs = path::resolve_lexical(cwd, s);
    if path::invalid_prefix(&abs) {
        return Err(std::io::ErrorKind::NotFound.into());
    }
    if no_symlinks {
        return logical_abs_checked(&abs, trailing_slash, trailing_dot, mode, true);
    }
    let target = if logical { logical_abs_checked(&abs, trailing_slash, trailing_dot, mode, false)? } else { abs };
    // Win32 canonicalization can erase missing/.. or file/.. before the
    // filesystem sees it. Validate such paths component by component.
    if mode != CanonMode::Missing && (!cfg!(windows) || !s.contains(".."))
        && !trailing_dot
    {
        if let Ok(clean) = path::canonicalize_clean(&target) {
            if trailing_slash && !clean.is_dir() {
                return Err(std::io::Error::new(std::io::ErrorKind::Other, "Not a directory"));
            }
            return Ok(clean);
        }
    }
    let mut stack: Vec<std::ffi::OsString> = Vec::new();
    let mut resolved = PathBuf::new();
    push_path_comps(&target, &mut resolved, &mut stack, true);
    let mut visited: rustc_hash::FxHashSet<PathBuf> = rustc_hash::FxHashSet::default();
    let mut hops = 0u32;
    let mut need_dir_at_end = trailing_slash || trailing_dot;
    let mut require_existing_dir_at_end = trailing_dot;
    let mut loop_origin: Option<(PathBuf, usize)> = None;
    while let Some(part) = stack.pop() {
        if part == "." {
            continue;
        }
        if part == ".." {
            resolved.pop();
            continue;
        }
        resolved.push(&part);
        let is_last = stack.is_empty();
        match fs::symlink_metadata(&resolved) {
            Ok(m) if m.file_type().is_symlink() => {
                hops += 1;
                let is_cycle = !visited.insert(resolved.clone()) || hops > 1000;
                if is_cycle {
                    if mode == CanonMode::Missing {
                        if let Some((orig_path, orig_rem)) = loop_origin.take() {
                            resolved = orig_path;
                            stack.truncate(orig_rem);
                        }
                        visited.clear();
                        continue;
                    }
                    return Err(std::io::Error::new(std::io::ErrorKind::Other, "Too many levels of symbolic links"));
                }
                if loop_origin.is_none() {
                    loop_origin = Some((resolved.clone(), stack.len()));
                }
                let link_target = fs::read_link(&resolved)?;
                let lt_str = path::disk_name(link_target.as_os_str());
                if is_last {
                    if lt_str.ends_with('/') || (cfg!(windows) && lt_str.ends_with('\\')) {
                        need_dir_at_end = true;
                    }
                    if ends_with_dot_comp(&lt_str) {
                        need_dir_at_end = true;
                        require_existing_dir_at_end = true;
                    }
                }
                let is_abs = link_target.is_absolute();
                if !is_abs {
                    resolved.pop();
                }
                push_path_comps(&link_target, &mut resolved, &mut stack, is_abs);
            }
            Ok(m) => {
                if loop_origin.as_ref().is_some_and(|(_, rem)| stack.len() <= *rem) {
                    loop_origin = None;
                    visited.clear();
                }
                if mode != CanonMode::Missing && (!is_last || need_dir_at_end) && !m.is_dir() {
                    return Err(std::io::Error::new(std::io::ErrorKind::Other, "Not a directory"));
                }
            }
            Err(e) => {
                if loop_origin.as_ref().is_some_and(|(_, rem)| stack.len() <= *rem) {
                    loop_origin = None;
                    visited.clear();
                }
                if mode == CanonMode::Existing
                    || (mode == CanonMode::AllButLast && (!is_last || require_existing_dir_at_end))
                {
                    return Err(e);
                }
            }
        }
    }
    if mode != CanonMode::Missing && (need_dir_at_end || mode == CanonMode::Existing) {
        match fs::metadata(&resolved) {
            Ok(m) => {
                if need_dir_at_end && !m.is_dir() {
                    return Err(std::io::Error::new(std::io::ErrorKind::Other, "Not a directory"));
                }
            }
            Err(e) => {
                if mode == CanonMode::Existing || require_existing_dir_at_end {
                    return Err(e);
                }
            }
        }
    }
    if let Ok(clean) = path::canonicalize_clean(&resolved) {
        if mode != CanonMode::Missing && need_dir_at_end && !clean.is_dir() {
            return Err(std::io::Error::new(std::io::ErrorKind::Other, "Not a directory"));
        }
        return Ok(clean);
    }
    Ok(resolved)
}

#[inline(never)]
pub fn realpath(args: &[String], io: &Io, cwd: &Path) -> i32 {
    let (mut mode, mut no_symlinks, mut logical, mut quiet, mut zero) =
        (CanonMode::AllButLast, false, false, false, false);
    let mut rel_to: Option<String> = None;
    let mut rel_base_arg: Option<String> = None;
    let mut paths = Vec::new();
    let mut done = false;
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        if !done && a == "--" { done = true; }
        else if !done && a.starts_with('-') && a.len() > 1 {
            if a == "-e" || a == "--canonicalize-existing" { mode = CanonMode::Existing; }
            else if a == "-m" || a == "--canonicalize-missing" { mode = CanonMode::Missing; }
            else if a == "-s" || a == "--no-symlinks" || a == "--strip" { no_symlinks = true; logical = false; }
            else if a == "-q" || a == "--quiet" { quiet = true; }
            else if a == "-z" || a == "--zero" { zero = true; }
            else if let Some(v) = a.strip_prefix("--relative-to=") { rel_to = Some(v.to_string()); }
            else if a == "--relative-to" {
                i += 1;
                match args.get(i) {
                    Some(v) => rel_to = Some(v.clone()),
                    None => { crate::applets::err_opt_arg(io, "realpath", "--relative-to"); return 1; }
                }
            } else if let Some(v) = a.strip_prefix("--relative-base=") { rel_base_arg = Some(v.to_string()); }
            else if a == "--relative-base" {
                i += 1;
                match args.get(i) {
                    Some(v) => rel_base_arg = Some(v.clone()),
                    None => { crate::applets::err_opt_arg(io, "realpath", "--relative-base"); return 1; }
                }
            }
            else if a == "-P" || a == "--physical" { logical = false; no_symlinks = false; }
            else if a == "-L" || a == "--logical" { logical = true; no_symlinks = false; }
            else if !a.starts_with("--") {
                for c in a[1..].chars() {
                    match c {
                        'e' => mode = CanonMode::Existing,
                        'm' => mode = CanonMode::Missing,
                        's' => { no_symlinks = true; logical = false; }
                        'q' => quiet = true,
                        'z' => zero = true,
                        'P' => { logical = false; no_symlinks = false; }
                        'L' => { logical = true; no_symlinks = false; }
                        _ => {
                            crate::applets::err_invalid_opt(io, "realpath", c);
                            return 1;
                        }
                    }
                }
            } else {
                crate::applets::err_unrec_opt(io, "realpath", a);
                return 1;
            }
        } else {
            paths.push(a.to_string());
        }
        i += 1;
    }
    if paths.is_empty() {
        io.err("realpath: missing operand\n");
        return 1;
    }
    let sep = if zero { '\0' } else { '\n' };
    let rel_to_dir = match rel_to {
        Some(ref r) => match realpath_resolve(r, cwd, mode, no_symlinks, logical) {
            Ok(p) => Some(p),
            Err(e) => {
                if !quiet {
                    crate::applets::err_io(io, "realpath", r, &e);
                }
                return 1;
            }
        },
        None => None,
    };
    let rel_base_dir = match rel_base_arg {
        Some(ref r) => match realpath_resolve(r, cwd, mode, no_symlinks, logical) {
            Ok(p) => Some(p),
            Err(e) => {
                if !quiet {
                    crate::applets::err_io(io, "realpath", r, &e);
                }
                return 1;
            }
        },
        None => None,
    };
    let effective_rel_to = rel_to_dir.as_ref().or(rel_base_dir.as_ref());
    let mut out = String::new();
    let mut st = 0;
    for p in paths {
        match realpath_resolve(&p, cwd, mode, no_symlinks, logical) {
            Ok(res) => {
                let under_base = match rel_base_dir {
                    Some(ref rb) => res.starts_with(rb) && rel_to_dir.as_ref().is_none_or(|to| to.starts_with(rb)),
                    None => true,
                };
                let s = if under_base {
                    if let Some(base) = effective_rel_to {
                        if let Some(rp) = rel_path(base, &res) {
                            path::to_posix(&rp)
                        } else {
                            path::to_posix(&res)
                        }
                    } else {
                        path::to_posix(&res)
                    }
                } else {
                    path::to_posix(&res)
                };
                out.push_str(&s);
                out.push(sep);
            }
            Err(e) => {
                if !quiet {
                    crate::applets::err_io(io, "realpath", &p, &e);
                }
                st = 1;
            }
        }
    }
    write_text(io, "realpath", &out, st, 1)
}

// ========================================================================= readlink

#[inline(never)]
pub fn readlink(args: &[String], io: &Io, cwd: &Path) -> i32 {
    let mut canon: Option<CanonMode> = None;
    let (mut no_newline, mut verbose, mut zero) = (false, false, false);
    let mut paths = Vec::new();
    let mut done = false;
    for a in args {
        let s = a.as_str();
        if !done && s == "--" {
            done = true;
        } else if !done && s.starts_with('-') && s.len() > 1 {
            if s == "-f" || s == "--canonicalize" {
                canon = Some(CanonMode::AllButLast);
            } else if s == "-e" || s == "--canonicalize-existing" {
                canon = Some(CanonMode::Existing);
            } else if s == "-m" || s == "--canonicalize-missing" {
                canon = Some(CanonMode::Missing);
            } else if s == "-n" || s == "--no-newline" {
                no_newline = true;
            } else if s == "-q" || s == "--quiet" || s == "-s" || s == "--silent" {
                verbose = false;
            } else if s == "-v" || s == "--verbose" {
                verbose = true;
            } else if s == "-z" || s == "--zero" {
                zero = true;
            } else if !s.starts_with("--") {
                for c in s[1..].chars() {
                    match c {
                        'f' => canon = Some(CanonMode::AllButLast),
                        'e' => canon = Some(CanonMode::Existing),
                        'm' => canon = Some(CanonMode::Missing),
                        'n' => no_newline = true,
                        'q' | 's' => verbose = false,
                        'v' => verbose = true,
                        'z' => zero = true,
                        _ => {
                            crate::applets::err_invalid_opt(io, "readlink", c);
                            return 1;
                        }
                    }
                }
            } else {
                crate::applets::err_unrec_opt(io, "readlink", s);
                return 1;
            }
        } else {
            paths.push(a.clone());
        }
    }
    if paths.is_empty() {
        io.err("readlink: missing operand\n");
        return 1;
    }
    let sep = if zero { '\0' } else { '\n' };
    if no_newline && paths.len() > 1 {
        io.err("readlink: ignoring --no-newline with multiple arguments\n");
    }
    let suppress_nl = no_newline && paths.len() == 1;
    let mut out = String::new();
    let mut st = 0;
    for p in &paths {
        let res: std::io::Result<String> = match canon {
            Some(mode) => realpath_resolve(p, cwd, mode, false, false).map(|pb| path::to_posix(&pb)),
            None if path::IS_WIN && has_trailing_slash(p) => Err(std::io::ErrorKind::InvalidInput.into()),
            None => {
                let full = path::resolve(cwd, p);
                std::fs::read_link(&full).map(|t| link_display(&t))
            }
        };
        match res {
            Ok(s) => {
                out.push_str(&s);
                if !suppress_nl {
                    out.push(sep);
                }
            }
            Err(e) => {
                if verbose {
                    crate::applets::err_io(io, "readlink", p, &e);
                }
                st = 1;
            }
        }
    }
    write_text(io, "readlink", &out, st, 1)
}

// ========================================================================= mktemp

#[inline(never)]
pub fn mktemp(args: &[String], io: &Io, cwd: &Path) -> i32 {
    // An absent in-process value means unset. Standalone dispatch reads TMPDIR
    // in env_applet_ctx and passes it through mktemp_with_tmpdir.
    mktemp_with_tmpdir(args, io, cwd, None)
}

pub fn mktemp_with_tmpdir(args: &[String], io: &Io, cwd: &Path, env_tmpdir: Option<&str>) -> i32 {
    let (mut is_dir, mut dry_run, mut quiet, mut deprecated_t) = (false, false, false, false);
    let mut tmpdir: Option<String> = None;
    let mut suffix: Option<String> = None;
    let mut tmpl: Option<String> = None;
    let mut i = 0;
    let mut done = false;
    while i < args.len() {
        let a = args[i].as_str();
        if !done && a == "--" {
            done = true;
        } else if !done && (a == "-d" || a == "--directory") {
            is_dir = true;
        } else if !done && (a == "-u" || a == "--dry-run") {
            dry_run = true;
        } else if !done && (a == "-q" || a == "--quiet") {
            quiet = true;
        } else if !done && a == "-t" {
            deprecated_t = true;
            if tmpdir.is_none() {
                tmpdir = Some(String::new());
            }
        } else if !done && a == "--tmpdir" {
            // GNU: --tmpdir takes an OPTIONAL argument only via --tmpdir=DIR; bare --tmpdir does NOT consume next arg.
            tmpdir = Some(String::new());
        } else if !done && a.starts_with("--tmpdir=") {
            tmpdir = Some(a["--tmpdir=".len()..].to_string());
        } else if !done && a == "-p" {
            if i + 1 >= args.len() {
                io.err("mktemp: option requires an argument -- 'p'\n");
                return 1;
            }
            i += 1;
            tmpdir = Some(args[i].clone());
        } else if !done && a.starts_with("--suffix=") {
            suffix = Some(a["--suffix=".len()..].to_string());
        } else if !done && a == "--suffix" {
            if i + 1 >= args.len() {
                io.err("mktemp: option '--suffix' requires an argument\n");
                return 1;
            }
            i += 1;
            suffix = Some(args[i].clone());
        } else if !done && a.starts_with("--") {
            crate::applets::err_unrec_opt(io, "mktemp", a);
            return 1;
        } else if !done && a.starts_with('-') && a.len() > 1 {
            let bs = a.as_bytes();
            let mut k = 1;
            while k < bs.len() {
                match bs[k] {
                    b'd' => is_dir = true,
                    b'u' => dry_run = true,
                    b'q' => quiet = true,
                    b't' => {
                        deprecated_t = true;
                        if tmpdir.is_none() {
                            tmpdir = Some(String::new());
                        }
                    }
                    b'p' => {
                        if k + 1 < bs.len() {
                            tmpdir = Some(a[k + 1..].to_string());
                        } else if i + 1 < args.len() {
                            i += 1;
                            tmpdir = Some(args[i].clone());
                        } else {
                            io.err("mktemp: option requires an argument -- 'p'\n");
                            return 1;
                        }
                        break;
                    }
                    c => {
                        crate::applets::err_invalid_opt(io, "mktemp", c as char);
                        return 1;
                    }
                }
                k += 1;
            }
        } else {
            if tmpl.is_some() {
                io.err("mktemp: too many templates\n");
                return 1;
            }
            tmpl = Some(a.to_string());
        }
        i += 1;
    }

    let is_abs_str = |s: &str| -> bool {
        s.starts_with('/')
            || (path::IS_WIN && (s.starts_with('\\') || (s.len() >= 2 && s.as_bytes()[0].is_ascii_alphabetic() && s.as_bytes()[1] == b':')))
    };

    // Resolve default temp directory while preserving relative TMPDIR display prefix (matches GNU).
    let norm_disp = |s: &str| -> String {
        if path::IS_WIN { s.replace('\\', "/") } else { s.to_string() }
    };
    let default_tmp_with_disp = || -> (PathBuf, Option<String>) {
        #[cfg(windows)]
        let root = path::temp_override();
        #[cfg(not(windows))]
        let root: Option<PathBuf> = None;
        if let Some(vs) = env_tmpdir.filter(|v| !v.is_empty()) {
            let env_dir = path::resolve(cwd, vs);
            // A changed TEMP/TMP may supersede an inherited relative TMPDIR.
            if let Some(dir) = root.filter(|dir| dir != &env_dir) {
                return (dir, None);
            }
            let dir = env_dir;
            let pfx = if is_abs_str(vs) {
                None
            } else {
                let norm = norm_disp(vs);
                Some(if norm.ends_with('/') { norm } else { format!("{}/", norm) })
            };
            (dir, pfx)
        } else if let Some(dir) = root {
            (dir, None)
        } else {
            // On Unix temp_dir() itself consults the parent TMPDIR.
            (if cfg!(unix) { PathBuf::from("/tmp") } else { std::env::temp_dir() }, None)
        }
    };

    let suffix = suffix.map(|s| path::decode_path(&s).into_owned());
    if let Some(ref suf) = suffix {
        if suf.contains('/') || (path::IS_WIN && suf.contains('\\')) {
            io.errf(format_args!("mktemp: invalid suffix '{}', contains directory separator\n", suf));
            return 1;
        }
    }

    let explicit_suffix = suffix.as_deref().unwrap_or("");
    let has_explicit_suffix = suffix.is_some();

    let (base_dir, template, rel_disp_prefix): (PathBuf, String, Option<String>) = match (tmpl, tmpdir) {
        (None, None) => {
            let (dir, pfx) = default_tmp_with_disp();
            (dir, "tmp.XXXXXXXXXX".to_string(), pfx)
        }
        (None, Some(d)) => {
            if d.is_empty() {
                let (dir, pfx) = default_tmp_with_disp();
                (dir, "tmp.XXXXXXXXXX".to_string(), pfx)
            } else {
                let d_dec = path::decode_path(&d);
                let pfx = if is_abs_str(&d_dec) {
                    None
                } else {
                    let norm = norm_disp(&d_dec);
                    Some(if norm.ends_with('/') { norm } else { format!("{}/", norm) })
                };
                (path::resolve(cwd, &d), "tmp.XXXXXXXXXX".to_string(), pfx)
            }
        }
        (Some(t), None) => {
            let t_dec = path::decode_path(&t);
            if t_dec.contains('/') || (path::IS_WIN && t_dec.contains('\\')) || path::drive_relative(&t_dec) {
                let rel_pfx = if !is_abs_str(&t_dec) {
                    let norm = norm_disp(&t_dec);
                    norm.rsplit_once('/').map(|(d, _)| format!("{}/", d))
                } else {
                    None
                };
                let p = path::resolve(cwd, &t);
                if path::invalid_prefix(&p) {
                    if !quiet { err_act(io, "mktemp: invalid template", &t, &std::io::ErrorKind::NotFound.into()); }
                    return 1;
                }
                let dir = p.parent().map(|x| x.to_path_buf()).unwrap_or_else(|| cwd.to_path_buf());
                let name = p
                    .file_name()
                    .map(|x| path::disk_name(x).into_owned())
                    .unwrap_or_else(|| t_dec.into_owned());
                (dir, name, rel_pfx)
            } else {
                (cwd.to_path_buf(), t_dec.into_owned(), Some(String::new()))
            }
        }
        (Some(t), Some(d)) => {
            let t_dec = path::decode_path(&t);
            let has_sep = t_dec.contains('/') || (path::IS_WIN && t_dec.contains('\\'));
            if deprecated_t && has_sep {
                io.errf(format_args!("mktemp: invalid template, '{}', contains directory separator\n", t));
                return 1;
            }
            if is_abs_str(&t_dec) {
                io.errf(format_args!("mktemp: invalid template, '{}'; with --tmpdir, it may not be absolute\n", t));
                return 1;
            }
            let (base_d, base_pfx) = if d.is_empty() {
                default_tmp_with_disp()
            } else {
                let d_dec = path::decode_path(&d);
                let pfx = if is_abs_str(&d_dec) {
                    None
                } else {
                    let norm = norm_disp(&d_dec);
                    Some(if norm.ends_with('/') { norm } else { format!("{}/", norm) })
                };
                (path::resolve(cwd, &d), pfx)
            };
            if has_sep {
                let norm_t = norm_disp(&t_dec);
                let (sub, name) = norm_t.rsplit_once('/').unwrap();
                let dir = join_disk_name(&base_d, sub);
                let pfx = base_pfx.map(|bp| format!("{}{}/", bp, sub));
                (dir, name.to_string(), pfx)
            } else {
                (base_d, t_dec.into_owned(), base_pfx)
            }
        }
    };

    if path::invalid_prefix(&base_dir) || path::drive_relative(&template) {
        if !quiet { crate::applets::err_val(io, "mktemp", "invalid template", &template); }
        return 1;
    }
    if has_explicit_suffix && !template.ends_with('X') {
        io.errf(format_args!("mktemp: with --suffix, template '{}' must end in X\n", template));
        return 1;
    }

    // Find rightmost run of >= 3 'X'
    let bytes = template.as_bytes();
    let mut end = bytes.len();
    while end > 0 && bytes[end - 1] != b'X' {
        end -= 1;
    }
    let mut start = end;
    while start > 0 && bytes[start - 1] == b'X' {
        start -= 1;
    }
    if end - start < 3 {
        crate::applets::err_val(io, "mktemp", "too few X's in template", &template);
        return 1;
    }
    let prefix = &template[..start];
    let tail = format!("{}{}", &template[end..], explicit_suffix);
    let xlen = end - start;

    if dry_run {
        // GNU `mktemp -u`: allow non-existent parent dir, but reject an existing non-directory parent.
        let parent_not_dir = match fs::metadata(&base_dir) {
            Ok(m) => !m.is_dir(),
            Err(e) => {
                #[cfg(unix)]
                let notdir = e.raw_os_error() == Some(libc::ENOTDIR);
                #[cfg(not(unix))]
                let notdir = e.kind() == std::io::ErrorKind::NotADirectory;
                notdir
            }
        };
        if parent_not_dir {
            if !quiet {
                let kind = if is_dir { "directory" } else { "file" };
                let full_tmpl = match rel_disp_prefix {
                    Some(ref pfx) => format!("{}{}{}", pfx, template, explicit_suffix),
                    None => path::to_posix(&base_dir.join(format!("{}{}", template, explicit_suffix))),
                };
                io.errf(format_args!("mktemp: failed to create {} via template '{}': Not a directory\n", kind, full_tmpl));
            }
            return 1;
        }
    }

    for _ in 0..256 {
        let rand_part = crate::shell::random_alnum(xlen);
        let fname = format!("{}{}{}", prefix, rand_part, tail);
        let candidate = path::win_verbatim_if_trailing(join_disk_name(&base_dir, &fname));
        let disp_out = || match rel_disp_prefix {
            Some(ref pfx) => format!("{}{}", pfx, fname),
            None => path::to_posix(&candidate),
        };
        if dry_run {
            if !candidate.exists() {
                return write_text(io, "mktemp", &format!("{}\n", disp_out()), 0, 1);
            }
            continue;
        }
        let res = if is_dir {
            crate::shell::create_private_temp_dir(&candidate)
        } else {
            crate::shell::open_private_temp_file(&candidate).map(|_| ())
        };
        match res {
            Ok(()) => {
                return write_text(io, "mktemp", &format!("{}\n", disp_out()), 0, 1);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => {
                if !quiet {
                    let kind = if is_dir { "directory" } else { "file" };
                    let full_tmpl = match rel_disp_prefix {
                        Some(ref pfx) => format!("{}{}{}", pfx, template, explicit_suffix),
                        None => path::to_posix(&base_dir.join(format!("{}{}", template, explicit_suffix))),
                    };
                    io.errf(format_args!("mktemp: failed to create {} via template '{}': {}\n", kind, full_tmpl, io_err(&e)));
                }
                return 1;
            }
        }
    }
    if !quiet {
        io.err("mktemp: too many templates existed\n");
    }
    1
}

// ========================================================================= du

fn parse_block_size(s: &str) -> Option<u64> {
    if s.is_empty() { return None; }
    parse_size_allow_zero(s, false).or_else(|| {
        let (digits, unit) = s.split_at(s.bytes().take_while(u8::is_ascii_digit).count());
        let n = if digits.is_empty() { 1 } else { digits.parse::<u64>().ok()? };
        n.checked_mul(super::text::size_multiplier(unit)?).filter(|&v| v > 0)
    })
}

fn parse_size_allow_zero(s: &str, allow_zero: bool) -> Option<u64> {
    let s = s.trim();
    if s.is_empty() { return None; }
    let (num, mult) = if let Some(r) = s.strip_suffix("KB").or_else(|| s.strip_suffix("kB")) { (r, 1000u64) }
        else if let Some(r) = s.strip_suffix("MB") { (r, 1_000_000) }
        else if let Some(r) = s.strip_suffix("GB") { (r, 1_000_000_000) }
        else if let Some(r) = s.strip_suffix("TB") { (r, 1_000_000_000_000) }
        else if let Some(r) = s.strip_suffix("KiB").or_else(|| s.strip_suffix("kiB")) { (r, 1024) }
        else if let Some(r) = s.strip_suffix("MiB") { (r, 1024 * 1024) }
        else if let Some(r) = s.strip_suffix("GiB") { (r, 1024u64.pow(3)) }
        else if let Some(r) = s.strip_suffix("TiB") { (r, 1024u64.pow(4)) }
        else if let Some(r) = s.strip_suffix('K').or_else(|| s.strip_suffix('k')) { (r, 1024) }
        else if let Some(r) = s.strip_suffix('M').or_else(|| s.strip_suffix('m')) { (r, 1024 * 1024) }
        else if let Some(r) = s.strip_suffix('G').or_else(|| s.strip_suffix('g')) { (r, 1024 * 1024 * 1024) }
        else if let Some(r) = s.strip_suffix('T').or_else(|| s.strip_suffix('t')) { (r, 1024u64.pow(4)) }
        else if let Some(r) = s.strip_suffix('b') { (r, 1) }
        else { (s, 1) };
    let n = if num.is_empty() { 1 } else { num.parse::<u64>().ok()? };
    n.checked_mul(mult).filter(|&v| allow_zero || v > 0)
}

fn parse_du_threshold(s: &str) -> Option<(bool, u64)> {
    let t = s.trim();
    if t.is_empty() { return None; }
    let (neg, rest) = if let Some(r) = t.strip_prefix('-') {
        (true, r)
    } else if let Some(r) = t.strip_prefix('+') {
        (false, r)
    } else {
        (false, t)
    };
    let val = parse_size_allow_zero(rest, true)?;
    if neg && val == 0 {
        return None;
    }
    Some((neg, val))
}

#[inline]
fn du_units(meta: &fs::Metadata, inodes: bool, apparent: bool) -> u64 {
    if inodes {
        1
    } else if apparent {
        if meta.is_dir() { 0 } else { meta.len() }
    } else {
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            meta.blocks().saturating_mul(512)
        }
        #[cfg(not(unix))]
        {
            if meta.is_dir() {
                0
            } else {
                ((meta.len() + 4095) / 4096) * 4096
            }
        }
    }
}

#[cfg(windows)]
type DuId = (u64, [u8; 16]);
#[cfg(not(windows))]
type DuId = (u64, u64);

// Use the same full-width file ID for explicit operands and directory
// entries, including links encountered in a later subtree.
#[cfg(windows)]
fn du_handle_id(file: &File) -> Option<DuId> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{GetFileInformationByHandleEx, FileIdInfo, FILE_ID_INFO};
    let mut info = FILE_ID_INFO::default();
    // SAFETY: the handle is live and the output buffer has the requested layout.
    let ok = unsafe {
        GetFileInformationByHandleEx(file.as_raw_handle(), FileIdInfo,
            std::ptr::from_mut(&mut info).cast(), std::mem::size_of::<FILE_ID_INFO>() as u32)
    };
    if ok != 0 && info.FileId.Identifier != [0; 16] {
        Some((info.VolumeSerialNumber, info.FileId.Identifier))
    } else {
        let (dev, ino, _) = handle_id(file).ok()?;
        (ino != 0).then_some((dev, (ino as u128).to_le_bytes()))
    }
}

#[derive(Default)]
struct DuScan {
    seen: rustc_hash::FxHashSet<DuId>,
    root_device: Option<u64>,
    #[cfg(windows)]
    buffer: Vec<u16>,
}

// Windows DirEntry metadata lacks the file index. Fetch it together with
// the size in directory-sized batches, without opening each ordinary file.
// Reparse points still go through the normal metadata and follow checks.
#[cfg(windows)]
struct DuEntry {
    directory: bool,
    name: std::ffi::OsString,
    file: Option<(DuId, u64)>, // identity, length
}

#[cfg(windows)]
fn du_windows_entries(p: &Path, hidden: bool, buf: &mut Vec<u16>) -> Option<Vec<DuEntry>> {
    use std::os::windows::{ffi::OsStringExt, fs::OpenOptionsExt, io::AsRawHandle};
    use windows_sys::Win32::Foundation::ERROR_NO_MORE_FILES;
    use windows_sys::Win32::Storage::FileSystem::{
        FileIdExtdDirectoryInfo, GetFileInformationByHandleEx, FILE_ATTRIBUTE_DIRECTORY,
        FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_ID_EXTD_DIR_INFO,
        FILE_LIST_DIRECTORY, FILE_READ_ATTRIBUTES,
    };
    let dir = OpenOptions::new().access_mode(FILE_LIST_DIRECTORY | FILE_READ_ATTRIBUTES)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS).open(p).ok()?;
    let volume = du_handle_id(&dir)?.0;
    // No short names are needed. Reuse a 32 KiB page across directories.
    buf.resize(16 * 1024, 0);
    let mut entries = Vec::new();
    loop {
        // SAFETY: buf is writable for the entire byte count passed here.
        let ok = unsafe {
            GetFileInformationByHandleEx(dir.as_raw_handle(), FileIdExtdDirectoryInfo,
                buf.as_mut_ptr().cast(), (buf.len() * 2) as u32)
        };
        if ok == 0 {
            // Fall back to read_dir on unsupported filesystems or errors.
            // No entries have been counted until the entire scan succeeds.
            return (std::io::Error::last_os_error().raw_os_error() == Some(ERROR_NO_MORE_FILES as i32))
                .then_some(entries);
        }
        let mut rest = buf.as_slice();
        loop {
            let header = rest.get(..std::mem::size_of::<FILE_ID_EXTD_DIR_INFO>() / 2)?;
            // SAFETY: the checked header is initialized and contains integers only.
            let e = unsafe { header.as_ptr().cast::<FILE_ID_EXTD_DIR_INFO>().read_unaligned() };
            let start = std::mem::offset_of!(FILE_ID_EXTD_DIR_INFO, FileName) / 2;
            let name = rest.get(start..start + e.FileNameLength as usize / 2)?;
            if name != [46] && name != [46, 46] {
                let kind = e.FileAttributes & (FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT);
                let directory = kind == FILE_ATTRIBUTE_DIRECTORY;
                let id = e.FileId.Identifier;
                let file = (kind == 0 && id != [0; 16]).then_some(((volume, id), e.EndOfFile.max(0) as u64));
                let name = if hidden && file.is_some() { Default::default() } else { std::ffi::OsString::from_wide(name) };
                entries.push(DuEntry { name, directory, file });
            }
            if e.NextEntryOffset == 0 { break; }
            if e.NextEntryOffset % 2 != 0 { return None; }
            rest = rest.get(e.NextEntryOffset as usize / 2..)?;
        }
    }
}

#[derive(Clone, Copy)]
enum DuHuman<'a> {
    None,
    Unit(&'a str),
    Binary,
    Si,
}

// An explicit multiplier (even 1) suppresses the suffix in GNU du.
fn du_block_size(s: &str) -> Option<(u64, DuHuman<'static>)> {
    let (digits, suffix) = s.split_at(s.bytes().take_while(u8::is_ascii_digit).count());
    let canonical = match suffix.as_bytes() {
        b"b" => Some("b"),
        [prefix, rest @ ..] => {
            let units = match rest {
                b"" => ["K", "M", "G", "T", "P", "E"],
                b"B" => ["kB", "MB", "GB", "TB", "PB", "EB"],
                b"iB" | b"ib" => ["KiB", "MiB", "GiB", "TiB", "PiB", "EiB"],
                _ => return None,
            };
            units.into_iter().find(|unit| unit.as_bytes()[0].eq_ignore_ascii_case(prefix))
        }
        _ => None,
    };
    let Some(unit) = canonical else { return Some((parse_block_size(s)?, DuHuman::None)); };
    let scale = parse_block_size(unit)?;
    if digits.is_empty() { return Some((scale, DuHuman::Unit(unit))); }
    let size = digits.parse::<u64>().ok()?.checked_mul(scale)?;
    (size > 0).then_some((size, DuHuman::None))
}

struct DuCfg<'a> {
    time: Option<char>,
    time_fmt: &'a str,
    tz: Option<&'a str>,
    max_depth: Option<usize>,
    all: bool,
    apparent: bool,
    inodes: bool,
    deref: bool,
    deref_args: bool,
    count_links: bool,
    one_file_system: bool,
    separate_dirs: bool,
    block_size: u64,
    human: DuHuman<'a>,
    sep: char,
    threshold: Option<(bool, u64)>,
    excludes: &'a [crate::pattern::Pattern],
}

fn du_is_excluded(disp: &str, name: &str, excludes: &[crate::pattern::Pattern]) -> bool {
    if excludes.is_empty() {
        return false;
    }
    excludes.iter().any(|pat| pat.matches(name) || pat.matches(disp))
}

fn du_print(out: &mut String, total: u64, latest: Option<SystemTime>, disp: &str, cfg: &DuCfg<'_>) {
    let pass = match cfg.threshold {
        None => true,
        Some((false, t)) => total >= t,
        Some((true, t)) => total <= t,
    };
    if pass {
        write_du_line(out, total, latest, disp, cfg);
    }
}

#[allow(clippy::too_many_arguments)]
fn du_walk(
    disp: &str,
    p: &Path,
    depth: usize,
    known_dir: bool,
    cfg: &DuCfg<'_>,
    ancestors: &mut Vec<PathBuf>,
    scan: &mut DuScan,
    out: &mut String,
    io: &Io,
    st: &mut i32,
) -> (u64, u64, Option<SystemTime>) {
    if depth >= 256 {
        crate::applets::err_val(io, "du", "maximum directory nesting exceeded at", &(disp));
        *st = 1;
        return (0, 0, None);
    }
    let base_name = p.file_name().map(path::disk_name).unwrap_or_else(|| std::borrow::Cow::Borrowed(disp));
    if du_is_excluded(disp, &base_name, cfg.excludes) {
        return (0, 0, None);
    }
    let follow = cfg.deref || (cfg.deref_args && depth == 0);
    let mut latest = None;
    let (is_dir, own_units) = if known_dir {
        // An ordinary child directory from the Windows batch already
        // has all the metadata needed to charge its own units.
        (true, u64::from(cfg.inodes))
    } else {
        let meta = match if follow { fs::metadata(p) } else { fs::symlink_metadata(p) } {
            Ok(m) => m,
            Err(e) => {
                err_act(io, "du: cannot access", disp, &e);
                *st = 1;
                return (0, 0, None);
            }
        };
        let is_dir = meta.is_dir() && (!meta.file_type().is_symlink() || follow);
        let dedup = !cfg.count_links && (!is_dir || depth == 0);
        if dedup || cfg.one_file_system {
            #[cfg(unix)]
            let id = {
                use std::os::unix::fs::MetadataExt;
                Some((meta.dev(), meta.ino()))
            };
            #[cfg(windows)]
            let id = open_for_id(p, follow).and_then(|f| du_handle_id(&f));
            #[cfg(not(any(unix, windows)))]
            let id: Option<DuId> = None;
            // Each command-line operand starts a new filesystem boundary.
            // The Windows batch path only bypasses this for ordinary entries
            // with no reparse point, which share their parent's volume.
            if cfg.one_file_system {
                let device = id.map(|key| key.0);
                if depth == 0 {
                    scan.root_device = device;
                } else if matches!((scan.root_device, device), (Some(root), Some(dev)) if root != dev) {
                    return (0, 0, None);
                }
            }
            if dedup && id.is_some_and(|key| !scan.seen.insert(key)) {
                return (0, 0, None);
            }
        }
        latest = cfg.time.map(|kind| ls_time_of(&meta, kind));
        (is_dir, du_units(&meta, cfg.inodes, cfg.apparent))
    };
    let mut total = own_units;
    let mut sub_total = own_units;
    if is_dir {
        let canon = if follow { fs::canonicalize(p).ok() } else { None };
        if let Some(ref c) = canon {
            if ancestors.contains(c) {
                crate::applets::err_val(io, "du", "warning: circular directory structure at", &(disp));
                *st = 1;
                return (0, 0, None);
            }
            ancestors.push(c.clone());
        }
        let hidden = cfg.max_depth.is_some_and(|md| depth >= md) && cfg.excludes.is_empty();
        #[cfg(windows)]
        let entries = if cfg.time.is_none() { du_windows_entries(p, hidden, &mut scan.buffer) } else { None };
        #[cfg(windows)]
        if !cfg.count_links {
            if let Some(entries) = &entries { scan.seen.reserve(entries.len()); }
        }
        let mut visit = |name: &std::ffi::OsStr, directory: bool, _file: Option<(DuId, u64)>| {
            #[cfg(windows)]
            if let Some((id, len)) = _file {
                let print = cfg.all && cfg.max_depth.is_none_or(|md| depth < md);
                let mut child_disp = String::new();
                if print || !cfg.excludes.is_empty() {
                    let name = path::disk_name(name);
                    child_disp = join_disp(disp, &name);
                    if du_is_excluded(&child_disp, &name, cfg.excludes) { return; }
                }
                if !cfg.count_links && !scan.seen.insert(id) { return; }
                let units = if cfg.inodes { 1 } else if cfg.apparent { len } else { len.div_ceil(4096) * 4096 };
                if print { du_print(out, units, None, &child_disp, cfg); }
                total += units;
                sub_total += units;
                return;
            }
            let child_disp = join_disp(disp, &path::disk_name(name));
            let child_p = path::win_verbatim_if_trailing(p.join(name));
            let (cp, cf, child_time) = du_walk(&child_disp, &child_p, depth + 1, directory, cfg, ancestors, scan, out, io, st);
            latest = latest.max(child_time);
            total += cp;
            sub_total += cf;
        };
        #[cfg(windows)]
        let scanned = if let Some(mut entries) = entries {
            if !hidden { crate::applets::sort_cold(&mut entries, |a, b| a.name.cmp(&b.name)); }
            for e in entries { visit(&e.name, e.directory, e.file); }
            true
        } else {
            false
        };
        #[cfg(not(windows))]
        let scanned = false;
        if !scanned {
            match fs::read_dir(p) {
                Ok(rd) if hidden => {
                    for ent in rd.flatten() { visit(&ent.file_name(), false, None); }
                }
                Ok(rd) => {
                    let mut ents: Vec<_> = rd.flatten().collect();
                    crate::applets::sort_dir_entries(&mut ents);
                    for ent in ents { visit(&ent.file_name(), false, None); }
                }
                Err(e) => {
                    err_act(io, "du: cannot read directory", disp, &e);
                    *st = 1;
                }
            }
        }
        if canon.is_some() {
            ancestors.pop();
        }
    }
    let show = (is_dir || cfg.all || depth == 0) && cfg.max_depth.map_or(true, |md| depth <= md);
    if show { du_print(out, total, latest, disp, cfg); }
    let parent_contrib = if is_dir && cfg.separate_dirs { 0 } else { total };
    (parent_contrib, sub_total, latest)
}

fn write_du_line(out: &mut String, total: u64, latest: Option<SystemTime>, disp: &str, cfg: &DuCfg<'_>) {
    let (human, inodes, block_size, sep) = (cfg.human, cfg.inodes, cfg.block_size, cfg.sep);
    match human {
        DuHuman::Binary => out.push_str(&human_size(total)),
        DuHuman::Si => out.push_str(&human_size_si(total)),
        DuHuman::None | DuHuman::Unit(_) => {
            let units = if inodes { total } else { total.div_ceil(block_size) };
            let _ = write!(out, "{}", units);
            if let DuHuman::Unit(unit) = human { out.push_str(unit); }
        }
    }
    if let Some(time) = latest {
        let (secs, ns) = systime_to_epoch(time);
        let (offset, zone, _) = sys_ops::resolve_tz_at(cfg.tz, false, secs);
        out.push('\t');
        out.push_str(&sys_ops::format_date(cfg.time_fmt, secs, ns, offset, &zone));
    }
    let _ = write!(out, "\t{}{}", disp, sep);
}

#[inline(never)]
pub fn du_with_block_env(args: &[String], io: &Io, cwd: &Path, env_bs: Option<&str>) -> i32 {
    let (mut all, mut apparent, mut inodes, mut total_flag, mut deref, mut deref_args, mut zero, mut count_links, mut separate_dirs) =
        (false, false, false, false, false, false, false, false, false);
    let mut one_file_system = false;
    let mut human = DuHuman::None;
    let mut max_depth: Option<usize> = None;
    let mut saw_summarize = false;
    let ctx = env_bs.unwrap_or_default();
    let (block, tz) = ctx.split_once('\0').unwrap_or((ctx, ""));
    let mut time = None;
    let mut time_fmt = LONG_ISO_TIME;
    let mut block_size = parse_block_size(block).unwrap_or(1024);
    let mut threshold: Option<(bool, u64)> = None;
    let mut exclude_pats: Vec<String> = Vec::new();
    let mut files0_from: Option<String> = None;
    let mut paths = Vec::new();
    let mut done = false;
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        if !done && a == "--" { done = true; }
        else if !done && a.starts_with('-') && a.len() > 1 {
            if a == "--time" { time = Some('m'); }
            else if let Some(v) = a.strip_prefix("--time=") {
                let Some(kind) = file_time_kind(v) else { crate::applets::err_arg_for(io, "du", v, "--time"); return 1 };
                time = Some(kind);
            }
            else if a == "--time-style" || a.starts_with("--time-style=") {
                let v = if let Some(v) = a.strip_prefix("--time-style=") { v } else {
                    i += 1;
                    let Some(v) = args.get(i) else { crate::applets::err_opt_arg(io, "du", a); return 1; };
                    v
                };
                time_fmt = match v {
                    "full-iso" => FULL_ISO_TIME,
                    "long-iso" => LONG_ISO_TIME,
                    "iso" => "%Y-%m-%d",
                    _ if v.starts_with('+') => &v[1..],
                    _ => { crate::applets::err_arg_for(io, "du", v, "--time-style"); return 1; }
                };
            }
            else if a == "--summarize" { saw_summarize = true; }
            else if a == "--all" { all = true; }
            else if a == "--apparent-size" { apparent = true; }
            else if a == "--inodes" { inodes = true; }
            else if a == "--human-readable" { human = DuHuman::Binary; }
            else if a == "--si" { human = DuHuman::Si; }
            else if a == "--total" { total_flag = true; }
            else if a == "--dereference" { deref = true; deref_args = false; }
            else if a == "--dereference-args" { deref_args = true; deref = false; }
            else if a == "--no-dereference" { deref = false; deref_args = false; }
            else if a == "--one-file-system" { one_file_system = true; }
            else if a == "--count-links" { count_links = true; }
            else if a == "--separate-dirs" { separate_dirs = true; }
            else if a == "--null" { zero = true; }
            else if a == "--bytes" { apparent = true; block_size = 1; human = DuHuman::None; }
            else if let Some(v) = a.strip_prefix("--exclude=") {
                exclude_pats.push(v.to_string());
            } else if a == "--exclude" {
                i += 1;
                match args.get(i) {
                    Some(v) => exclude_pats.push(v.clone()),
                    None => { crate::applets::err_opt_arg(io, "du", "--exclude"); return 1; }
                }
            } else if let Some(v) = a.strip_prefix("--exclude-from=") {
                if let Err(e) = read_du_exclude_file(v, cwd, io, &mut exclude_pats) {
                    io.errf(format_args!("du: cannot open '{}' for reading: {}\n", v, e));
                    return 1;
                }
            } else if a == "--exclude-from" {
                i += 1;
                let Some(v) = args.get(i) else { crate::applets::err_opt_arg(io, "du", "--exclude-from"); return 1; };
                if let Err(e) = read_du_exclude_file(v, cwd, io, &mut exclude_pats) {
                    io.errf(format_args!("du: cannot open '{}' for reading: {}\n", v, e));
                    return 1;
                }
            } else if let Some(v) = a.strip_prefix("--files0-from=") {
                files0_from = Some(v.to_string());
            } else if a == "--files0-from" {
                i += 1;
                match args.get(i) {
                    Some(v) => files0_from = Some(v.clone()),
                    None => { crate::applets::err_opt_arg(io, "du", "--files0-from"); return 1; }
                }
            } else if let Some(v) = a.strip_prefix("--threshold=") {
                match parse_du_threshold(v) {
                    Some(t) => threshold = Some(t),
                    None => { crate::applets::err_val(io, "du", "invalid --threshold argument", v); return 1; }
                }
            } else if a == "--threshold" {
                i += 1;
                let v = args.get(i).map(|s| s.as_str()).unwrap_or("");
                match parse_du_threshold(v) {
                    Some(t) => threshold = Some(t),
                    None => { crate::applets::err_val(io, "du", "invalid --threshold argument", v); return 1; }
                }
            } else if let Some(v) = a.strip_prefix("--max-depth=") {
                match v.parse::<usize>() {
                    Ok(n) => max_depth = Some(n),
                    Err(_) => {
                        crate::applets::err_val(io, "du", "invalid maximum depth", &(v));
                        return 1;
                    }
                }
            }
            else if a == "--max-depth" {
                i += 1;
                let v = args.get(i).map(|s| s.as_str()).unwrap_or("");
                match v.parse::<usize>() {
                    Ok(n) => max_depth = Some(n),
                    Err(_) => {
                        crate::applets::err_val(io, "du", "invalid maximum depth", &(v));
                        return 1;
                    }
                }
            }
            else if let Some(v) = a.strip_prefix("--block-size=") {
                match du_block_size(v) {
                    Some(pair) => (block_size, human) = pair,
                    None => {
                        crate::applets::err_val(io, "du", "invalid --block-size argument", &(v));
                        return 1;
                    }
                }
            } else if a == "--block-size" {
                i += 1;
                let v = args.get(i).map(|s| s.as_str()).unwrap_or("");
                match du_block_size(v) {
                    Some(pair) => (block_size, human) = pair,
                    None => {
                        crate::applets::err_val(io, "du", "invalid --block-size argument", &(v));
                        return 1;
                    }
                }
            } else if !a.starts_with("--") {
                let bs = a.as_bytes();
                let mut k = 1;
                while k < bs.len() {
                    match bs[k] {
                        b's' => saw_summarize = true,
                        b'a' => all = true,
                        b'h' => human = DuHuman::Binary,
                        b'k' => { block_size = 1024; human = DuHuman::None; }
                        b'm' => { block_size = 1024 * 1024; human = DuHuman::None; }
                        b'b' => { apparent = true; block_size = 1; human = DuHuman::None; }
                        b'c' => total_flag = true,
                        b'L' => { deref = true; deref_args = false; }
                        b'H' => { deref_args = true; deref = false; }
                        b'P' => { deref = false; deref_args = false; }
                        b'x' => one_file_system = true,
                        b'l' => count_links = true,
                        b'S' => separate_dirs = true,
                        b'0' => zero = true,
                        b't' => {
                            let v = if k + 1 < bs.len() { &a[k + 1..] } else { i += 1; args.get(i).map(|s| s.as_str()).unwrap_or("") };
                            match parse_du_threshold(v) {
                                Some(t) => threshold = Some(t),
                                None => { crate::applets::err_val(io, "du", "invalid --threshold argument", v); return 1; }
                            }
                            break;
                        }
                        b'X' => {
                            let v = if k + 1 < bs.len() { &a[k + 1..] } else { i += 1; args.get(i).map(|s| s.as_str()).unwrap_or("") };
                            if let Err(e) = read_du_exclude_file(v, cwd, io, &mut exclude_pats) {
                                io.errf(format_args!("du: cannot open '{}' for reading: {}\n", v, e));
                                return 1;
                            }
                            break;
                        }
                        b'd' => {
                            let v = if k + 1 < bs.len() { &a[k + 1..] } else { i += 1; args.get(i).map(|s| s.as_str()).unwrap_or("") };
                            match v.parse::<usize>() {
                                Ok(n) => max_depth = Some(n),
                                Err(_) => {
                                    crate::applets::err_val(io, "du", "invalid maximum depth", &(v));
                                    return 1;
                                }
                            }
                            break;
                        }
                        b'B' => {
                            let v = if k + 1 < bs.len() { &a[k + 1..] } else { i += 1; args.get(i).map(|s| s.as_str()).unwrap_or("") };
                            match du_block_size(v) {
                                Some(pair) => (block_size, human) = pair,
                                None => {
                                    crate::applets::err_val(io, "du", "invalid -B argument", &(v));
                                    return 1;
                                }
                            }
                            break;
                        }
                        c => {
                            crate::applets::err_invalid_opt(io, "du", c as char);
                            return 1;
                        }
                    }
                    k += 1;
                }
            } else {
                crate::applets::err_unrec_opt(io, "du", a);
                return 1;
            }
        } else {
            paths.push(a.to_string());
        }
        i += 1;
    }
    if saw_summarize && all {
        io.err("du: cannot both summarize and show all entries\n");
        return 1;
    }
    if saw_summarize && max_depth.is_none() {
        max_depth = Some(0);
    } else if saw_summarize {
        if max_depth == Some(0) {
            io.err("du: warning: summarizing is the same as using --max-depth=0\n");
        } else {
            io.err("du: warning: summarizing conflicts with --max-depth\n");
            return 1;
        }
    }
    let mut st = 0;
    if let Some(ref f0) = files0_from {
        if !paths.is_empty() {
            io.errf(format_args!("du: extra operand '{}'\nfile operands cannot be combined with --files0-from\n", paths[0]));
            return 1;
        }
        let data = if f0 == "-" {
            let mut b = Vec::new();
            if let Some(mut f) = io.fds[0].as_deref() {
                if let Err(e) = f.read_to_end(&mut b) {
                    io.errf(format_args!("du: cannot read '-': {}\n", io_err(&e)));
                    return 1;
                }
            }
            b
        } else {
            match fs::read(path::resolve(cwd, f0)) {
                Ok(b) => b,
                Err(e) => {
                    io.errf(format_args!("du: cannot open '{}' for reading: {}\n", f0, io_err(&e)));
                    return 1;
                }
            }
        };
        if !data.is_empty() {
            let slice = if data.last() == Some(&0) { &data[..data.len() - 1] } else { &data[..] };
            for (idx, part) in slice.split(|&b| b == 0).enumerate() {
                if part.is_empty() {
                    io.errf(format_args!("du: {}:{}: invalid zero-length file name\n", f0, idx + 1));
                    st = 1;
                } else {
                    paths.push(crate::shell::encode_raw_bytes(part));
                }
            }
        }
    } else if paths.is_empty() {
        paths.push(".".into());
    }
    let compiled_excludes: Vec<crate::pattern::Pattern> = exclude_pats.iter().map(|p| crate::pattern::compile_str(p)).collect();
    let cfg = DuCfg {
        time,
        time_fmt,
        tz: (!tz.is_empty()).then_some(tz),
        max_depth,
        all,
        apparent,
        inodes,
        deref,
        deref_args,
        count_links,
        one_file_system,
        separate_dirs,
        block_size,
        human,
        sep: if zero { '\0' } else { '\n' },
        threshold,
        excludes: &compiled_excludes,
    };
    let mut out = String::new();
    let mut grand = 0u64;
    let mut latest = None;
    let mut ancestors = Vec::new();
    let mut scan = DuScan::default();
    for p in paths {
        let rp = path::resolve(cwd, &p);
        let (_, sub, timestamp) = du_walk(&p, &rp, 0, false, &cfg, &mut ancestors, &mut scan, &mut out, io, &mut st);
        grand += sub;
        latest = latest.max(timestamp);
    }
    if total_flag {
        write_du_line(&mut out, grand, latest, "total", &cfg);
    }
    write_text(io, "du", &out, st, 1)
}

fn read_du_exclude_file(f: &str, cwd: &Path, io: &Io, out: &mut Vec<String>) -> Result<(), String> {
    let text = if f == "-" {
        let mut s = String::new();
        if let Some(mut fd) = io.fds[0].as_deref() {
            fd.read_to_string(&mut s).map_err(|e| io_err(&e))?;
        }
        s
    } else {
        fs::read_to_string(path::resolve(cwd, f)).map_err(|e| io_err(&e))?
    };
    for line in text.lines() {
        let l = line.strip_suffix('\r').unwrap_or(line);
        if !l.is_empty() {
            out.push(l.to_string());
        }
    }
    Ok(())
}

#[cfg(test)]
mod audit_tests {
    use super::*;

    #[test]
    fn dot_and_dotdot_are_refused() {
        for f in [".", "./", "..", "../", "a/.", "a/..", "../..", "a/./", "/tmp/.."] {
            assert!(is_dot_or_dotdot(f), "{}", f);
        }
        for f in ["a", ".a", "..a", "a.", "a/b", "./a", "../a", "..."] {
            assert!(!is_dot_or_dotdot(f), "{}", f);
        }
    }

    #[test]
    fn root_is_detected() {
        assert!(is_root_dir(Path::new("/")));
        assert!(is_root_dir(Path::new("/tmp/..")));
        assert!(!is_root_dir(&std::env::temp_dir()));
    }

    #[test]
    fn inside_check() {
        let base = std::env::temp_dir().join(format!("fsh-inside-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(base.join("a/b")).unwrap();
        assert!(is_inside(&base.join("a/b/z"), &base.join("a")));
        assert!(is_inside(&base.join("a/new/deeper"), &base.join("a")));
        assert!(is_inside(&base.join("a"), &base.join("a")));
        assert!(!is_inside(&base.join("ab"), &base.join("a")));
        assert!(!is_inside(&base.join("x/a"), &base.join("a")));
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn issue_29_ln_symlink_target_normalization() {
        let cwd = std::env::temp_dir().join("fsh-ln-norm-test");
        let lp_root = cwd.join("rel_dot.txt");
        let lp_sub = cwd.join("sub").join("rel_parent.txt");

        // Relative paths on Windows convert '/' -> '\' for NTFS reparse point, while keeping shown display intact.
        let (shown, target) = ln_symlink_target_w("./target.txt", &cwd, &lp_root, false, true);
        assert_eq!(shown, "./target.txt");
        assert_eq!(target, r".\target.txt");

        let (shown, target) = ln_symlink_target_w("../target.txt", &cwd, &lp_sub, false, true);
        assert_eq!(shown, "../target.txt");
        assert_eq!(target, r"..\target.txt");

        let (shown, target) = ln_symlink_target_w("a/b/c.txt", &cwd, &lp_root, false, true);
        assert_eq!(shown, "a/b/c.txt");
        assert_eq!(target, r"a\b\c.txt");

        let (shown, target) = ln_symlink_target_w(r"..\target.txt", &cwd, &lp_sub, false, true);
        assert_eq!(shown, r"..\target.txt");
        assert_eq!(target, r"..\target.txt");

        let (shown, target) = ln_symlink_target_w("C:/foo/bar.txt", &cwd, &lp_root, false, true);
        assert_eq!(shown, "C:/foo/bar.txt");
        assert_eq!(target, r"C:\foo\bar.txt");

        // ln -sr (--relative): shown keeps POSIX '/', Windows fs_target uses '\'.
        let (shown, target) = ln_symlink_target_w("target.txt", &cwd, &lp_sub, true, true);
        assert_eq!(shown, "../target.txt");
        assert_eq!(target, r"..\target.txt");

        let (shown, target) = ln_symlink_target_w("dir/sub/file.txt", &cwd, &lp_sub, true, true);
        assert_eq!(shown, "../dir/sub/file.txt");
        assert_eq!(target, r"..\dir\sub\file.txt");

        // Unix mode leaves '/' untouched.
        let (shown, target) = ln_symlink_target_w("./target.txt", &cwd, &lp_root, false, false);
        assert_eq!(shown, "./target.txt");
        assert_eq!(target, "./target.txt");
        let (shown, target) = ln_symlink_target_w("target.txt", &cwd, &lp_sub, true, false);
        assert_eq!(shown, "../target.txt");
        assert_eq!(target, "../target.txt");

        #[cfg(windows)]
        {
            assert_eq!(normalize_win_symlink_target(Path::new("./target.txt")), PathBuf::from(r".\target.txt"));
            assert_eq!(normalize_win_symlink_target(Path::new("../dir/sub/")), PathBuf::from(r"..\dir\sub\"));
            assert_eq!(normalize_win_symlink_target(Path::new("//srv/share/a")), PathBuf::from(r"\\srv\share\a"));
            // POSIX drive path & cross-drive ln -sr fallback on Windows
            let (shown, target) = ln_symlink_target_w("/d/repo/file.txt", Path::new(r"C:\work"), Path::new(r"C:\work\link.txt"), false, true);
            assert_eq!(shown, "/d/repo/file.txt");
            assert_eq!(target, r"D:\repo\file.txt");
            let (shown, target) = ln_symlink_target_w("/d/repo/file.txt", Path::new(r"C:\work"), Path::new(r"C:\work\link.txt"), true, true);
            assert_eq!(shown, "/d/repo/file.txt");
            assert_eq!(target, r"D:\repo\file.txt");
            // /tmpfoo should NOT be hijacked as /tmp
            let (_, target) = ln_symlink_target_w("/tmp/a/b", &cwd, &lp_root, false, true);
            assert!(!target.contains('/'), "expected backslashes in /tmp symlink target: {}", target);
        }
    }
}
