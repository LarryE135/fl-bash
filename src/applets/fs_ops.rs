//! Lean, zero-extra-dep, in-process filesystem applets:
//! `mkdir`, `rm`, `rmdir`, `cp`, `mv`, `touch`, `ls`, `ln`, `realpath`, `mktemp`, `du`.
use crate::applets::sys_ops;
use crate::path;
use crate::shell::Io;
use std::fs::{self, File, OpenOptions};
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

fn io_err(e: &std::io::Error) -> String {
    crate::shell::io_err_text(e)
}

/// Prompt on stderr and read one line from fd 0; returns true iff response starts with 'y'/'Y'.
/// At EOF (non-interactive / /dev/null / tool calls), safely returns false.
fn confirm_prompt(io: &Io, prompt: &str) -> bool {
    crate::shell::flush_out();
    io.err(prompt);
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

fn clear_readonly(p: &Path) {
    if let Ok(m) = fs::symlink_metadata(p) {
        let mut perms = m.permissions();
        if perms.readonly() {
            perms.set_readonly(false);
            let _ = fs::set_permissions(p, perms);
        }
    }
}

/// Return `(dev/volume, ino/file_index, nlink)` for `p` (`follow` = follow symlinks).
fn file_id_nlink(p: &Path, follow: bool) -> Option<(u64, u64, u64)> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let m = if follow { fs::metadata(p) } else { fs::symlink_metadata(p) }.ok()?;
        Some((m.dev(), m.ino(), m.nlink()))
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
        use windows_sys::Win32::Storage::FileSystem::{
            CreateFileW, GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION,
            FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
            FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
        };
        let wide: Vec<u16> = p.as_os_str().encode_wide().chain(Some(0)).collect();
        let flags = FILE_FLAG_BACKUP_SEMANTICS | if follow { 0 } else { FILE_FLAG_OPEN_REPARSE_POINT };
        let h = unsafe {
            CreateFileW(
                wide.as_ptr(),
                0,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                std::ptr::null(),
                OPEN_EXISTING,
                flags,
                std::ptr::null_mut(),
            )
        };
        if h == INVALID_HANDLE_VALUE {
            return None;
        }
        let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
        let ok = unsafe { GetFileInformationByHandle(h, &mut info) };
        unsafe { CloseHandle(h) };
        if ok == 0 {
            return None;
        }
        let idx = ((info.nFileIndexHigh as u64) << 32) | (info.nFileIndexLow as u64);
        Some((info.dwVolumeSerialNumber as u64, idx, info.nNumberOfLinks as u64))
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (p, follow);
        None
    }
}

fn same_file_id(a: &Path, b: &Path, follow_a: bool, follow_b: bool) -> bool {
    match (file_id_nlink(a, follow_a), file_id_nlink(b, follow_b)) {
        (Some((d1, i1, _)), Some((d2, i2, _))) => d1 == d2 && i1 == i2,
        _ => false,
    }
}

fn same_dir_entry(a: &Path, b: &Path) -> bool {
    let na = path::normalize(a);
    let nb = path::normalize(b);
    let (Some(fa), Some(fb)) = (na.file_name(), nb.file_name()) else {
        return false;
    };
    let name_eq = if path::IS_WIN {
        fa.to_string_lossy().eq_ignore_ascii_case(&fb.to_string_lossy())
    } else {
        fa == fb
    };
    if !name_eq {
        return false;
    }
    let pa = na.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or_else(|| Path::new("."));
    let pb = nb.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or_else(|| Path::new("."));
    same_file_id(pa, pb, true, true)
}

// ========================================================================= mkdir

fn parse_octal_mode(s: &str) -> Option<u32> {
    let s = s.trim();
    if !s.is_empty() && s.bytes().all(|b| matches!(b, b'0'..=b'7')) {
        u32::from_str_radix(s, 8).ok()
    } else {
        None
    }
}

#[inline(never)]
pub fn mkdir(args: &[String], io: &Io, cwd: &Path) -> i32 {
    let (mut parents, mut verbose) = (false, false);
    let mut mode: Option<u32> = None;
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
                if let Some(ms) = args.get(i) {
                    if let Some(m) = parse_octal_mode(ms) {
                        mode = Some(m);
                    }
                }
            } else if let Some(ms) = a.strip_prefix("--mode=") {
                if let Some(m) = parse_octal_mode(ms) {
                    mode = Some(m);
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
                            if let Some(ms) = ms {
                                if let Some(m) = parse_octal_mode(ms) {
                                    mode = Some(m);
                                }
                            }
                            break;
                        }
                        c => {
                            io.errf(format_args!("mkdir: invalid option -- '{}'\n", c as char));
                            return 1;
                        }
                    }
                    k += 1;
                }
            } else {
                io.errf(format_args!("mkdir: unrecognized option '{}'\n", a));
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
        let p = path::resolve(cwd, &d);
        if parents && verbose {
            // Create ancestor directories one component at a time so `-pv` reports every created directory
            let norm_disp = d.replace('\\', "/");
            let mut cur_disp = String::new();
            let mut failed = false;
            for (idx, part) in norm_disp.split('/').enumerate() {
                if part.is_empty() {
                    if idx == 0 && norm_disp.starts_with('/') {
                        cur_disp.push('/');
                    }
                    continue;
                }
                if !cur_disp.is_empty() && !cur_disp.ends_with('/') {
                    cur_disp.push('/');
                }
                cur_disp.push_str(part);
                let cur_p = path::resolve(cwd, &cur_disp);
                if cur_p.is_dir() {
                    continue;
                }
                match fs::create_dir(&cur_p) {
                    Ok(()) => {
                        crate::umask::fix_new_path(&cur_p, true);
                        io.outf(format_args!("mkdir: created directory '{}'\n", cur_disp));
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && cur_p.is_dir() => {}
                    Err(e) => {
                        io.errf(format_args!("mkdir: cannot create directory '{}': {}\n", cur_disp, io_err(&e)));
                        st = 1;
                        failed = true;
                        break;
                    }
                }
            }
            if !failed {
                #[cfg(unix)]
                if let Some(m) = mode {
                    use std::os::unix::fs::PermissionsExt;
                    let _ = fs::set_permissions(&p, fs::Permissions::from_mode(m));
                }
                #[cfg(not(unix))]
                let _ = mode;
            }
            continue;
        }
        let r = if parents { create_dir_all_masked(&p) } else { fs::create_dir(&p).map(|()| crate::umask::fix_new_path(&p, true)) };
        match r {
            Ok(()) => {
                #[cfg(unix)]
                if let Some(m) = mode {
                    use std::os::unix::fs::PermissionsExt;
                    let _ = fs::set_permissions(&p, fs::Permissions::from_mode(m));
                }
                #[cfg(not(unix))]
                let _ = mode;
                if verbose {
                    io.outf(format_args!("mkdir: created directory '{}'\n", d));
                }
            }
            Err(e) => {
                io.errf(format_args!("mkdir: cannot create directory '{}': {}\n", d, io_err(&e)));
                st = 1;
            }
        }
    }
    st
}

// ========================================================================= rmdir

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
                                io.errf(format_args!("rmdir: invalid option -- '{}'\n", c));
                                return 1;
                            }
                        }
                    }
                }
                _ => {
                    io.errf(format_args!("rmdir: unrecognized option '{}'\n", a));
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
    let mut st = 0;
    for d in dirs {
        let mut p = path::resolve(cwd, &d);
        loop {
            match fs::remove_dir(&p) {
                Ok(()) => {
                    if verbose {
                        io.outf(format_args!("rmdir: removing directory, '{}'\n", d));
                    }
                }
                Err(e) => {
                    let non_empty = e.kind() == std::io::ErrorKind::DirectoryNotEmpty || e.raw_os_error() == Some(145);
                    if !(ignore_non_empty && non_empty) {
                        io.errf(format_args!("rmdir: failed to remove '{}': {}\n", d, io_err(&e)));
                        st = 1;
                    }
                    break;
                }
            }
            if !parents {
                break;
            }
            match p.parent() {
                Some(par) if !par.as_os_str().is_empty() && par != cwd => p = par.to_path_buf(),
                _ => break,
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
    remove_tree_dev(p, None, force, None, None)
}

fn remove_tree_dev(p: &Path, disp: Option<&str>, force: bool, root_dev: Option<&RmFsDev>, io: Option<&Io>) -> std::io::Result<()> {
    let meta = match fs::symlink_metadata(p) {
        Ok(m) => m,
        Err(e) if force && e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    let ft = meta.file_type();
    if ft.is_symlink() {
        clear_readonly(p);
        #[cfg(windows)]
        {
            if fs::remove_file(p).is_err() {
                fs::remove_dir(p)?;
            }
            return Ok(());
        }
        #[cfg(not(windows))]
        {
            return fs::remove_file(p);
        }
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
        clear_readonly(p);
        // read the whole directory first and close it before going down: holding one open
        // directory per level ran out of descriptors ("Too many open files") on deep trees
        let names: Vec<PathBuf> = fs::read_dir(p)?.map(|e| e.map(|e| e.path())).collect::<std::io::Result<_>>()?;
        let mut first_err: Option<std::io::Error> = None;
        for child in names {
            let child_disp = disp.map(|d| join_disp(d, &child.file_name().unwrap_or_default().to_string_lossy()));
            if let Err(e) = remove_tree_dev(&child, child_disp.as_deref(), force, root_dev, io) {
                if first_err.is_none() {
                    first_err = Some(e);
                }
            }
        }
        if let Some(e) = first_err {
            return Err(e);
        }
        fs::remove_dir(p)
    } else {
        clear_readonly(p);
        fs::remove_file(p)
    }
}

fn remove_tree_interactive(p: &Path, disp: &str, force: bool, verbose: bool, root_dev: Option<&RmFsDev>, io: &Io) -> std::io::Result<()> {
    let meta = match fs::symlink_metadata(p) {
        Ok(m) => m,
        Err(e) if force && e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    let ft = meta.file_type();
    if ft.is_symlink() {
        if !confirm_prompt(io, &format!("rm: remove symbolic link '{}'? ", disp)) {
            return Ok(());
        }
        clear_readonly(p);
        #[cfg(windows)]
        let r = fs::remove_file(p).or_else(|_| fs::remove_dir(p));
        #[cfg(not(windows))]
        let r = fs::remove_file(p);
        if r.is_ok() && verbose {
            io.outf(format_args!("removed '{}'\n", disp));
        }
        return r;
    }
    if ft.is_dir() {
        if let Some(rdev) = root_dev {
            if rm_fs_dev(p, &meta) != *rdev {
                io.errf(format_args!("rm: skipping '{}', since it's on a different device\n", disp));
                return Err(std::io::Error::new(std::io::ErrorKind::Other, "different file system"));
            }
        }
        let mut ents: Vec<_> = fs::read_dir(p)?.filter_map(|e| e.ok()).collect();
        if !ents.is_empty() {
            if !confirm_prompt(io, &format!("rm: descend into directory '{}'? ", disp)) {
                return Ok(());
            }
            crate::applets::sort_dir_entries(&mut ents);
            for ent in ents {
                let name = ent.file_name().to_string_lossy().to_string();
                let child_disp = join_disp(disp, &name);
                remove_tree_interactive(&ent.path(), &child_disp, force, verbose, root_dev, io)?;
            }
        }
        if !confirm_prompt(io, &format!("rm: remove directory '{}'? ", disp)) {
            return Ok(());
        }
        clear_readonly(p);
        let r = fs::remove_dir(p);
        if r.is_ok() && verbose {
            io.outf(format_args!("removed directory '{}'\n", disp));
        }
        r
    } else {
        if !confirm_prompt(io, &format!("rm: remove regular file '{}'? ", disp)) {
            return Ok(());
        }
        clear_readonly(p);
        let r = fs::remove_file(p);
        if r.is_ok() && verbose {
            io.outf(format_args!("removed '{}'\n", disp));
        }
        r
    }
}

#[inline(never)]
pub fn rm(args: &[String], io: &Io, cwd: &Path) -> i32 {
    let (mut recursive, mut force, mut dir_ok, mut verbose) = (false, false, false, false);
    let mut interactive: u8 = 0; // 0=never, 1=-I (once), 2=-i (always)
    let mut no_preserve_root = false;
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
                "--preserve-root" => no_preserve_root = false,
                "--one-file-system" => one_fs = true,
                s if s.starts_with("--interactive=") => {
                    match &s["--interactive=".len()..] {
                        "" | "always" | "yes" => { interactive = 2; force = false; }
                        "once" => { interactive = 1; force = false; }
                        "never" | "no" | "none" => { interactive = 0; }
                        other => {
                            io.errf(format_args!("rm: invalid argument '{}' for '--interactive'\n", other));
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
                                io.errf(format_args!("rm: invalid option -- '{}'\n", c));
                                return 1;
                            }
                        }
                    }
                }
                _ => {
                    io.errf(format_args!("rm: unrecognized option '{}'\n", a));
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
        if !confirm_prompt(io, &format!("rm: remove {} argument{}? ", files.len(), if files.len() == 1 { "" } else { "s" })) {
            return 0;
        }
    }
    let mut st = 0;
    for f in files {
        // GNU rm: never `.` or `..` (also `dir/.`, `../..`), and with -r never the root
        if is_dot_or_dotdot(&f) {
            io.errf(format_args!("rm: refusing to remove '.' or '..' directory: skipping '{}'\n", f));
            st = 1;
            continue;
        }
        let p = path::resolve(cwd, &f);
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
        let meta = match fs::symlink_metadata(&p) {
            Ok(m) => m,
            Err(e) if force && e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => {
                io.errf(format_args!("rm: cannot remove '{}': {}\n", f, io_err(&e)));
                st = 1;
                continue;
            }
        };
        let ft = meta.file_type();
        let root_dev = if one_fs { Some(rm_fs_dev(&p, &meta)) } else { None };
        if interactive == 2 {
            if ft.is_dir() && !ft.is_symlink() {
                if recursive {
                    if let Err(e) = remove_tree_interactive(&p, &f, force, verbose, root_dev.as_ref(), io) {
                        if e.kind() != std::io::ErrorKind::Other {
                            io.errf(format_args!("rm: cannot remove '{}': {}\n", f, io_err(&e)));
                        }
                        st = 1;
                    }
                    continue;
                } else if dir_ok {
                    if !confirm_prompt(io, &format!("rm: remove directory '{}'? ", f)) {
                        continue;
                    }
                } else {
                    io.errf(format_args!("rm: cannot remove '{}': Is a directory\n", f));
                    st = 1;
                    continue;
                }
            } else {
                let kind = if ft.is_symlink() { "symbolic link" } else { "regular file" };
                if !confirm_prompt(io, &format!("rm: remove {} '{}'? ", kind, f)) {
                    continue;
                }
            }
        }
        let res = if ft.is_symlink() {
            clear_readonly(&p);
            #[cfg(windows)]
            {
                fs::remove_file(&p).or_else(|_| fs::remove_dir(&p))
            }
            #[cfg(not(windows))]
            {
                fs::remove_file(&p)
            }
        } else if ft.is_dir() {
            if recursive {
                remove_tree_dev(&p, Some(&f), force, root_dev.as_ref(), Some(io))
            } else if dir_ok {
                fs::remove_dir(&p)
            } else {
                io.errf(format_args!("rm: cannot remove '{}': Is a directory\n", f));
                st = 1;
                continue;
            }
        } else {
            if force {
                clear_readonly(&p);
            }
            fs::remove_file(&p)
        };
        match res {
            Ok(()) => {
                if verbose {
                    io.outf(format_args!("removed '{}'\n", f));
                }
            }
            Err(e) => {
                if !(one_fs && e.kind() == std::io::ErrorKind::Other) {
                    io.errf(format_args!("rm: cannot remove '{}': {}\n", f, io_err(&e)));
                }
                st = 1;
            }
        }
    }
    st
}

// ========================================================================= cp

#[derive(Clone, Copy)]
struct CpOpts {
    recursive: bool,
    force: bool,
    no_clobber: bool,
    no_clobber_fail: bool,
    interactive: bool,
    preserve: bool,
    preserve_links: bool,
    update: bool,
    verbose: bool,
    deref: bool,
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

fn join_disp(base: &str, name: &str) -> String {
    if base.ends_with('/') || base.ends_with('\\') {
        format!("{}{}", base, name)
    } else {
        format!("{}/{}", base, name)
    }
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

type HardlinkMap = Vec<((u64, u64), PathBuf)>;

fn copy_one(src: &Path, dst: &Path, src_disp: &str, dst_disp: &str, opts: CpOpts, io: &Io, hlinks: &mut Option<HardlinkMap>) -> Result<(), CopyErr> {
    let smeta = if opts.deref {
        fs::metadata(src)
    } else {
        fs::symlink_metadata(src)
    }
    .map_err(|e| CopyErr::Msg(format!("cannot stat '{}': {}", src_disp, io_err(&e))))?;

    if smeta.file_type().is_symlink() && !opts.deref {
        if let Ok(dm) = fs::symlink_metadata(dst) {
            if same_file_id(src, dst, false, false) {
                return Err(CopyErr::Msg(same_file_msg(src_disp, dst_disp)));
            }
            if opts.no_clobber {
                return if opts.no_clobber_fail { Err(CopyErr::SilentFail) } else { Ok(()) };
            }
            if opts.interactive && !confirm_prompt(io, &format!("cp: overwrite '{}'? ", dst_disp)) {
                return Err(CopyErr::SilentFail);
            }
            if !dm.file_type().is_dir() {
                clear_readonly(dst);
                let _ = fs::remove_file(dst);
            }
        }
        let target = fs::read_link(src).map_err(|e| CopyErr::Msg(io_err(&e)))?;
        make_symlink(&target, dst).map_err(|e| CopyErr::Msg(io_err(&e)))?;
        if opts.verbose {
            io.outf(format_args!("'{}' -> '{}'\n", src_disp, dst_disp));
        }
        return Ok(());
    }

    if smeta.is_dir() {
        if !opts.recursive {
            return Err(CopyErr::Msg(format!("-r not specified; omitting directory '{}'", src_disp)));
        }
        let created = !dst.exists();
        if created {
            create_dir_all_masked(dst).map_err(|e| CopyErr::Msg(format!("cannot create directory '{}': {}", dst_disp, io_err(&e))))?;
            if opts.verbose {
                io.outf(format_args!("'{}' -> '{}'\n", src_disp, dst_disp));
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
            let fstr = fname.to_string_lossy();
            match copy_one(&src.join(&fname), &dst.join(&fname), &join_disp(src_disp, &fstr), &join_disp(dst_disp, &fstr), opts, io, hlinks) {
                Ok(()) => {}
                Err(CopyErr::SilentFail) => {
                    if r.is_ok() {
                        r = Err(CopyErr::SilentFail);
                    }
                }
                Err(e) => {
                    r = Err(e);
                    break;
                }
            }
        }
        if canon.is_some() {
            CP_ANCESTORS.with(|a| a.borrow_mut().pop());
        }
        return r;
    }

    if let Ok(dm) = fs::symlink_metadata(dst) {
        if dm.file_type().is_symlink() && fs::metadata(dst).is_err() {
            return Err(CopyErr::Msg(format!("not writing through dangling symlink '{}'", dst_disp)));
        }
        if same_file_id(src, dst, opts.deref, true) {
            return Err(CopyErr::Msg(same_file_msg(src_disp, dst_disp)));
        }
        if opts.no_clobber {
            return if opts.no_clobber_fail { Err(CopyErr::SilentFail) } else { Ok(()) };
        }
        if opts.update {
            if let (Ok(st), Ok(dt)) = (smeta.modified(), fs::metadata(dst).and_then(|m| m.modified())) {
                if st <= dt {
                    return Ok(());
                }
            }
        }
        if opts.interactive && !confirm_prompt(io, &format!("cp: overwrite '{}'? ", dst_disp)) {
            return Err(CopyErr::SilentFail);
        }
        if opts.force {
            clear_readonly(dst);
        }
    }
    let src_link_key = if let Some(map) = hlinks.as_mut() {
        if let Some((dev, ino, nlink)) = file_id_nlink(src, opts.deref) {
            if nlink > 1 {
                if let Ok(idx) = map.binary_search_by_key(&(dev, ino), |&(k, _)| k) {
                    let first_dst = &map[idx].1;
                    if fs::symlink_metadata(dst).is_ok() {
                        clear_readonly(dst);
                        let _ = fs::remove_file(dst);
                    }
                    fs::hard_link(first_dst, dst)
                        .map_err(|e| CopyErr::Msg(format!("cannot create hard link '{}' to '{}': {}", dst_disp, first_dst.display(), io_err(&e))))?;
                    if opts.verbose {
                        io.outf(format_args!("'{}' => '{}'\n", src_disp, dst_disp));
                    }
                    return Ok(());
                }
                Some((dev, ino))
            } else {
                None
            }
        } else {
            None
        }
    } else {
        None
    };
    // GNU cp: a new file gets the source's mode less the umask, an existing one keeps its own
    // (std's copy gives both the source's mode as is)
    #[cfg(unix)]
    let keep_mode = {
        use std::os::unix::fs::PermissionsExt;
        fs::metadata(dst).ok().filter(|m| m.is_file()).map(|m| m.permissions().mode() & 0o7777)
    };
    if let Err(e) = fs::copy(src, dst) {
        if opts.force {
            let _ = fs::remove_file(dst);
            fs::copy(src, dst).map_err(|e2| CopyErr::Msg(format!("cannot create regular file '{}': {}", dst_disp, io_err(&e2))))?;
        } else {
            return Err(CopyErr::Msg(format!("cannot create regular file '{}': {}", dst_disp, io_err(&e))));
        }
    }
    if let (Some(map), Some(key)) = (hlinks.as_mut(), src_link_key) {
        if let Err(idx) = map.binary_search_by_key(&key, |&(k, _)| k) {
            map.insert(idx, (key, dst.to_path_buf()));
        }
    }
    #[cfg(unix)]
    if !opts.preserve {
        use std::os::unix::fs::PermissionsExt;
        let want = keep_mode.unwrap_or((smeta.permissions().mode() & 0o777) & !crate::umask::effective());
        let _ = fs::set_permissions(dst, fs::Permissions::from_mode(want));
    }
    if opts.preserve {
        if let Ok(mtime) = smeta.modified() {
            if let Ok(f) = OpenOptions::new().write(true).open(dst) {
                let mut ft = fs::FileTimes::new().set_modified(mtime);
                if let Ok(atime) = smeta.accessed() {
                    ft = ft.set_accessed(atime);
                }
                let _ = f.set_times(ft);
            }
        }
    }
    if opts.verbose {
        io.outf(format_args!("'{}' -> '{}'\n", src_disp, dst_disp));
    }
    Ok(())
}

#[inline(never)]
pub fn cp(args: &[String], io: &Io, cwd: &Path) -> i32 {
    let mut opts = CpOpts {
        recursive: false, force: false, no_clobber: false, no_clobber_fail: false, interactive: false, preserve: false,
        preserve_links: false, update: false, verbose: false, deref: true,
    };
    let mut target_dir: Option<String> = None;
    let mut no_target_dir = false;
    // -L / -H / --dereference given: follow symlinks even when copying recursively
    let mut follow = false;
    let mut ops = Vec::new();
    let mut done = false;
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        if !done && a == "--" {
            done = true;
        } else if !done && a.starts_with('-') && a.len() > 1 {
            if a == "--recursive" { opts.recursive = true; }
            else if a == "--archive" { opts.recursive = true; opts.preserve = true; opts.preserve_links = true; opts.deref = false; }
            else if a == "--force" { opts.force = true; }
            else if a == "--no-clobber" { opts.no_clobber = true; opts.no_clobber_fail = false; opts.interactive = false; }
            else if a == "--interactive" { opts.interactive = true; opts.no_clobber = false; opts.no_clobber_fail = false; }
            else if a == "--preserve" || a.starts_with("--preserve=") { opts.preserve = true; }
            else if a == "--update" { opts.update = true; }
            else if let Some(u) = a.strip_prefix("--update=") {
                match u {
                    "older" => { opts.update = true; opts.no_clobber = false; opts.no_clobber_fail = false; }
                    "none" => { opts.no_clobber = true; opts.no_clobber_fail = false; opts.update = false; }
                    "none-fail" => { opts.no_clobber = true; opts.no_clobber_fail = true; opts.update = false; }
                    "all" => { opts.update = false; opts.no_clobber = false; opts.no_clobber_fail = false; }
                    _ => {
                        io.errf(format_args!("cp: invalid argument '{}' for '--update'\n", u));
                        return 1;
                    }
                }
            }
            else if a == "--verbose" { opts.verbose = true; }
            else if a == "--dereference" { opts.deref = true; follow = true; }
            else if a == "--no-dereference" { opts.deref = false; follow = false; }
            else if a == "--no-target-directory" { no_target_dir = true; }
            else if a == "--target-directory" {
                i += 1;
                target_dir = args.get(i).cloned();
            } else if let Some(d) = a.strip_prefix("--target-directory=") {
                target_dir = Some(d.to_string());
            } else if !a.starts_with("--") {
                let bs = a.as_bytes();
                let mut k = 1;
                while k < bs.len() {
                    match bs[k] {
                        b'r' | b'R' => opts.recursive = true,
                        b'a' => { opts.recursive = true; opts.preserve = true; opts.preserve_links = true; opts.deref = false; }
                        b'd' => { opts.deref = false; follow = false; opts.preserve_links = true; }
                        b'P' => { opts.deref = false; follow = false; }
                        b'L' | b'H' => { opts.deref = true; follow = true; }
                        b'f' => opts.force = true,
                        b'n' => { opts.no_clobber = true; opts.interactive = false; }
                        b'p' => opts.preserve = true,
                        b'u' => opts.update = true,
                        b'v' => opts.verbose = true,
                        b'T' => no_target_dir = true,
                        b'i' => { opts.interactive = true; opts.no_clobber = false; }
                        b't' => {
                            if k + 1 < bs.len() {
                                target_dir = Some(a[k + 1..].to_string());
                            } else {
                                i += 1;
                                target_dir = args.get(i).cloned();
                            }
                            break;
                        }
                        c => {
                            io.errf(format_args!("cp: invalid option -- '{}'\n", c as char));
                            return 1;
                        }
                    }
                    k += 1;
                }
            } else {
                io.errf(format_args!("cp: unrecognized option '{}'\n", a));
                return 1;
            }
        } else {
            ops.push(a.to_string());
        }
        i += 1;
    }

    // GNU cp: copying recursively copies symbolic links as links unless -L / -H is given
    // (following them copied whatever they point at, `..` or `/` included)
    if opts.recursive && !follow {
        opts.deref = false;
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
        let dst = ops.pop().unwrap();
        let dst_p = path::resolve(cwd, &dst);
        let into = !no_target_dir && (ops.len() > 1 || dst_p.is_dir());
        (ops, dst, into)
    };

    let dst_base = path::resolve(cwd, &dst_str);
    if into_dir && !dst_base.is_dir() {
        io.errf(format_args!("cp: target '{}' is not a directory\n", dst_str));
        return 1;
    }
    let mut st = 0;
    let mut hlinks = if opts.preserve_links { Some(HardlinkMap::default()) } else { None };
    for s in sources {
        let sp = path::resolve(cwd, &s);
        let (dp, dst_disp) = if into_dir {
            match sp.file_name() {
                Some(name) => (dst_base.join(name), join_disp(&dst_str, &name.to_string_lossy())),
                None => (dst_base.clone(), dst_str.clone()),
            }
        } else {
            (dst_base.clone(), dst_str.clone())
        };
        if opts.recursive && (if opts.deref { fs::metadata(&sp) } else { fs::symlink_metadata(&sp) }).map_or(false, |m| m.is_dir()) && is_inside(&dp, &sp) {
            io.errf(format_args!("cp: cannot copy a directory, '{}', into itself, '{}'\n", s, dst_disp));
            st = 1;
            continue;
        }
        if let Err(e) = copy_one(&sp, &dp, &s, &dst_disp, opts, io, &mut hlinks) {
            if let CopyErr::Msg(msg) = e {
                io.errf(format_args!("cp: {}\n", msg));
            }
            st = 1;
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
    let t = f.trim_end_matches(|c| c == '/' || (path::IS_WIN && c == '\\'));
    let last = t.rsplit(|c| c == '/' || (path::IS_WIN && c == '\\')).next().unwrap_or(t);
    !t.is_empty() && (last == "." || last == "..")
}

/// `/` (or a Windows drive / share root such as `C:\`), after resolving `..` and symlinks.
fn is_root_dir(p: &Path) -> bool {
    let c = fs::canonicalize(p).unwrap_or_else(|_| path::normalize(p));
    c.parent().is_none()
}

// ========================================================================= mv

#[inline(never)]
pub fn mv(args: &[String], io: &Io, cwd: &Path) -> i32 {
    let (mut force, mut no_clobber, mut no_clobber_fail, mut interactive, mut update, mut verbose, mut no_target_dir) = (false, false, false, false, false, false, false);
    let mut target_dir: Option<String> = None;
    let mut ops = Vec::new();
    let mut done = false;
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        if !done && a == "--" {
            done = true;
        } else if !done && a.starts_with('-') && a.len() > 1 {
            if a == "--force" { force = true; interactive = false; no_clobber = false; no_clobber_fail = false; }
            else if a == "--no-clobber" { no_clobber = true; no_clobber_fail = false; interactive = false; }
            else if a == "--interactive" { interactive = true; no_clobber = false; no_clobber_fail = false; }
            else if a == "--update" { update = true; }
            else if let Some(u) = a.strip_prefix("--update=") {
                match u {
                    "older" => { update = true; no_clobber = false; no_clobber_fail = false; }
                    "none" => { no_clobber = true; no_clobber_fail = false; update = false; }
                    "none-fail" => { no_clobber = true; no_clobber_fail = true; update = false; }
                    "all" => { update = false; no_clobber = false; no_clobber_fail = false; }
                    _ => {
                        io.errf(format_args!("mv: invalid argument '{}' for '--update'\n", u));
                        return 1;
                    }
                }
            }
            else if a == "--verbose" { verbose = true; }
            else if a == "--no-target-directory" { no_target_dir = true; }
            else if a == "--target-directory" {
                i += 1;
                target_dir = args.get(i).cloned();
            } else if let Some(d) = a.strip_prefix("--target-directory=") {
                target_dir = Some(d.to_string());
            } else if !a.starts_with("--") {
                let bs = a.as_bytes();
                let mut k = 1;
                while k < bs.len() {
                    match bs[k] {
                        b'f' => { force = true; interactive = false; no_clobber = false; }
                        b'n' => { no_clobber = true; interactive = false; }
                        b'u' => update = true,
                        b'v' => verbose = true,
                        b'T' => no_target_dir = true,
                        b'i' => { interactive = true; no_clobber = false; }
                        b't' => {
                            if k + 1 < bs.len() {
                                target_dir = Some(a[k + 1..].to_string());
                            } else {
                                i += 1;
                                target_dir = args.get(i).cloned();
                            }
                            break;
                        }
                        c => {
                            io.errf(format_args!("mv: invalid option -- '{}'\n", c as char));
                            return 1;
                        }
                    }
                    k += 1;
                }
            } else {
                io.errf(format_args!("mv: unrecognized option '{}'\n", a));
                return 1;
            }
        } else {
            ops.push(a.to_string());
        }
        i += 1;
    }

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
        let dst = ops.pop().unwrap();
        let dst_p = path::resolve(cwd, &dst);
        let into = !no_target_dir && (ops.len() > 1 || dst_p.is_dir());
        (ops, dst, into)
    };
    let dst_base = path::resolve(cwd, &dst_str);
    if into_dir && !dst_base.is_dir() {
        io.errf(format_args!("mv: target '{}' is not a directory\n", dst_str));
        return 1;
    }
    let _ = force;
    let mut st = 0;
    for s in sources {
        let sp = path::resolve(cwd, &s);
        let (dp, dst_disp) = if into_dir {
            match sp.file_name() {
                Some(name) => (dst_base.join(name), join_disp(&dst_str, &name.to_string_lossy())),
                None => (dst_base.clone(), dst_str.clone()),
            }
        } else {
            (dst_base.clone(), dst_str.clone())
        };
        let sp_meta = match fs::symlink_metadata(&sp) {
            Ok(m) => m,
            Err(e) => {
                io.errf(format_args!("mv: cannot stat '{}': {}\n", s, io_err(&e)));
                st = 1;
                continue;
            }
        };
        // GNU: a directory cannot go below itself. Without this check the rename failed and
        // the copy fallback copied the directory into itself until paths grew too long.
        if sp_meta.is_dir() && is_inside(&dp, &sp) {
            if fs::canonicalize(&dp).ok() != fs::canonicalize(&sp).ok() || !into_dir {
                io.errf(format_args!("mv: cannot move '{}' to a subdirectory of itself, '{}'\n", s, dst_disp));
                st = 1;
                continue;
            }
        }
        if let Ok(dp_meta) = fs::symlink_metadata(&dp) {
            if same_file_id(&sp, &dp, false, false) {
                let win_case_rename = path::IS_WIN
                    && same_dir_entry(&sp, &dp)
                    && path::normalize(&sp).file_name() != path::normalize(&dp).file_name();
                if !win_case_rename {
                    io.errf(format_args!("mv: '{}' and '{}' are the same file\n", s, dst_disp));
                    st = 1;
                    continue;
                }
            }
            if no_clobber {
                if no_clobber_fail {
                    st = 1;
                }
                continue;
            }
            if update {
                if let (Ok(st_m), Ok(dt_m)) = (fs::metadata(&sp).and_then(|m| m.modified()), fs::metadata(&dp).and_then(|m| m.modified())) {
                    if st_m <= dt_m {
                        continue;
                    }
                }
            }
            if interactive && !confirm_prompt(io, &format!("mv: overwrite '{}'? ", dst_disp)) {
                st = 1;
                continue;
            }
            let src_dir = sp_meta.is_dir();
            let dst_dir = dp_meta.is_dir();
            if src_dir && dst_dir {
                // R7: Never silently merge into an existing non-empty directory!
                let is_empty = fs::read_dir(&dp).map(|mut rd| rd.next().is_none()).unwrap_or(false);
                if !is_empty {
                    io.errf(format_args!("mv: cannot overwrite '{}': Directory not empty\n", dst_disp));
                    st = 1;
                    continue;
                }
                if let Err(e) = fs::remove_dir(&dp) {
                    io.errf(format_args!("mv: cannot overwrite '{}': {}\n", dst_disp, io_err(&e)));
                    st = 1;
                    continue;
                }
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
        let r = fs::rename(&sp, &dp).or_else(|e| {
            // Windows rename may fail if target file exists or across drives
            if dp.is_file() {
                clear_readonly(&dp);
                let _ = fs::remove_file(&dp);
                if fs::rename(&sp, &dp).is_ok() {
                    return Ok(());
                }
            }
            // Cross-device fallback only when target doesn't exist (never merge dirs)
            if fs::symlink_metadata(&dp).is_err() {
                let cp_opts = CpOpts { recursive: true, force: true, no_clobber: false, no_clobber_fail: false, interactive: false, preserve: true, preserve_links: true, update: false, verbose: false, deref: false };
                let mut hlinks = Some(HardlinkMap::default());
                if copy_one(&sp, &dp, &s, &dst_disp, cp_opts, io, &mut hlinks).is_ok() {
                    let _ = remove_tree(&sp, true);
                    return Ok(());
                }
            }
            Err(e)
        });
        match r {
            Ok(()) => {
                if verbose {
                    io.outf(format_args!("renamed '{}' -> '{}'\n", s, dst_disp));
                }
            }
            Err(e) => {
                io.errf(format_args!("mv: cannot move '{}' to '{}': {}\n", s, dst_disp, io_err(&e)));
                st = 1;
            }
        }
    }
    st
}

// ========================================================================= touch

fn parse_touch_t(s: &str) -> Option<SystemTime> {
    let (main, sec_s) = match s.split_once('.') {
        Some((a, b)) => (a, b),
        None => (s, "0"),
    };
    let sec: i64 = sec_s.parse().ok()?;
    let (y, m, d, h, min): (i64, u32, u32, i64, i64) = match main.len() {
        8 => {
            let now_days = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs() as i64 / 86400;
            let (cy, _, _) = sys_ops::civil_from_days(now_days);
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
    let days = sys_ops::days_from_civil(y, m, d);
    let secs = days * 86400 + h * 3600 + min * 60 + sec;
    if secs >= 0 {
        Some(UNIX_EPOCH + Duration::from_secs(secs as u64))
    } else {
        UNIX_EPOCH.checked_sub(Duration::from_secs((-secs) as u64))
    }
}

fn epoch_to_systime(secs: i64, ns: u32) -> SystemTime {
    if secs >= 0 {
        UNIX_EPOCH + Duration::new(secs as u64, ns)
    } else if ns == 0 {
        UNIX_EPOCH.checked_sub(Duration::from_secs((-secs) as u64)).unwrap_or(UNIX_EPOCH)
    } else {
        UNIX_EPOCH
            .checked_sub(Duration::new((-(secs + 1)) as u64, 1_000_000_000 - ns))
            .unwrap_or(UNIX_EPOCH)
    }
}

#[inline(never)]
pub fn touch(args: &[String], io: &Io, cwd: &Path) -> i32 {
    let (mut no_create, mut only_a, mut only_m) = (false, false, false);
    let mut ts: Option<SystemTime> = None;
    let mut files = Vec::new();
    let mut done = false;
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        if !done && a == "--" {
            done = true;
        } else if !done && a.starts_with('-') && a.len() > 1 {
            if a == "-c" || a == "--no-create" { no_create = true; }
            else if a == "-a" { only_a = true; }
            else if a == "-m" { only_m = true; }
            else if a == "-d" || a == "--date" {
                i += 1;
                if let Some(sp) = args.get(i) {
                    match sys_ops::parse_date_string(sp, 0) {
                        Ok((secs, ns)) => ts = Some(epoch_to_systime(secs, ns)),
                        Err(e) => {
                            io.errf(format_args!("touch: {}\n", e));
                            return 1;
                        }
                    }
                }
            } else if let Some(sp) = a.strip_prefix("--date=").or_else(|| a.strip_prefix("-d")) {
                match sys_ops::parse_date_string(sp, 0) {
                    Ok((secs, ns)) => ts = Some(epoch_to_systime(secs, ns)),
                    Err(e) => {
                        io.errf(format_args!("touch: {}\n", e));
                        return 1;
                    }
                }
            } else if a == "-r" || a == "--reference" {
                i += 1;
                if let Some(rf) = args.get(i) {
                    let rp = path::resolve(cwd, rf);
                    match fs::metadata(&rp).and_then(|m| m.modified()) {
                        Ok(t) => ts = Some(t),
                        Err(e) => {
                            io.errf(format_args!("touch: failed to get attributes of '{}': {}\n", rf, io_err(&e)));
                            return 1;
                        }
                    }
                }
            } else if a == "-t" {
                i += 1;
                if let Some(sp) = args.get(i) {
                    match parse_touch_t(sp) {
                        Some(t) => ts = Some(t),
                        None => {
                            io.errf(format_args!("touch: invalid date format '{}'\n", sp));
                            return 1;
                        }
                    }
                }
            } else if !a.starts_with("--") {
                for c in a[1..].chars() {
                    match c {
                        'c' => no_create = true,
                        'a' => only_a = true,
                        'm' => only_m = true,
                        'f' => {}
                        'h' => {
                            io.err("touch: unsupported option '-h'\n");
                            return 1;
                        }
                        _ => {
                            io.errf(format_args!("touch: invalid option -- '{}'\n", c));
                            return 1;
                        }
                    }
                }
            } else {
                io.errf(format_args!("touch: unrecognized option '{}'\n", a));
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
    let set_a = only_a || !only_m;
    let set_m = only_m || !only_a;
    let target_time = ts.unwrap_or_else(SystemTime::now);
    let mut st = 0;
    for f in files {
        let p = path::resolve(cwd, &f);
        if !p.exists() {
            if no_create {
                continue;
            }
            if let Err(e) = crate::umask::open_create(&p, OpenOptions::new().create(true).write(true)) {
                io.errf(format_args!("touch: cannot touch '{}': {}\n", f, io_err(&e)));
                st = 1;
                continue;
            }
        }
        if let Ok(file) = OpenOptions::new().write(true).open(&p) {
            let mut ft = fs::FileTimes::new();
            if set_a { ft = ft.set_accessed(target_time); }
            if set_m { ft = ft.set_modified(target_time); }
            let _ = file.set_times(ft);
        }
    }
    st
}

// ========================================================================= ln

fn make_symlink(target: &Path, link: &Path) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        let is_dir = {
            let resolved = if target.is_absolute() {
                target.to_path_buf()
            } else {
                link.parent().unwrap_or(Path::new(".")).join(target)
            };
            fs::metadata(&resolved).map(|m| m.is_dir()).unwrap_or(false)
        };
        if is_dir {
            std::os::windows::fs::symlink_dir(target, link)
        } else {
            std::os::windows::fs::symlink_file(target, link)
        }
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(target, link)
    }
}

#[inline(never)]
pub fn ln(args: &[String], io: &Io, cwd: &Path) -> i32 {
    let (mut sym, mut force, mut interactive, mut verbose, mut no_target_dir, mut no_deref, mut relative) = (false, false, false, false, false, false, false);
    let mut target_dir: Option<String> = None;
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
            else if a == "--target-directory" { i += 1; target_dir = args.get(i).cloned(); }
            else if let Some(d) = a.strip_prefix("--target-directory=") { target_dir = Some(d.to_string()); }
            else if !a.starts_with("--") {
                for c in a[1..].chars() {
                    match c {
                        's' => sym = true,
                        'f' => { force = true; interactive = false; }
                        'i' => { interactive = true; force = false; }
                        'v' => verbose = true,
                        'T' => no_target_dir = true,
                        'n' => no_deref = true,
                        'r' => relative = true,
                        _ => {
                            io.errf(format_args!("ln: invalid option -- '{}'\n", c));
                            return 1;
                        }
                    }
                }
            } else {
                io.errf(format_args!("ln: unrecognized option '{}'\n", a));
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
    if relative && !sym {
        io.err("ln: cannot do --relative without --symbolic\n");
        return 1;
    }
    if no_target_dir {
        if target_dir.is_some() {
            io.err("ln: cannot combine --target-directory (-t) and --no-target-directory (-T)\n");
            return 1;
        }
        if ops.len() > 2 {
            io.errf(format_args!("ln: extra operand '{}'\n", ops[2]));
            return 1;
        }
    }
    let (targets, link_base, link_disp_base, into_dir) = if let Some(td) = target_dir {
        let p = path::resolve(cwd, &td);
        (ops, p, td, true)
    } else if ops.len() == 1 {
        let t = ops.pop().unwrap();
        let name = Path::new(&t).file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| t.clone());
        (vec![t], cwd.join(&name), name, false)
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
    let mut st = 0;
    for t in targets {
        let (lp, lp_disp) = if into_dir {
            let name = Path::new(&t).file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| t.clone());
            (link_base.join(&name), join_disp(&link_disp_base, &name))
        } else {
            (link_base.clone(), link_disp_base.clone())
        };
        let tp_opt = if !sym { Some(path::resolve(cwd, &t)) } else { None };
        if let Ok(lp_meta) = fs::symlink_metadata(&lp) {
            if let Some(ref tp) = tp_opt {
                if same_file_id(tp, &lp, false, false) && same_dir_entry(tp, &lp) {
                    io.errf(format_args!("ln: '{}' and '{}' are the same file\n", t, lp_disp));
                    st = 1;
                    continue;
                }
            } else if !lp_meta.file_type().is_symlink() && same_dir_entry(&path::resolve(cwd, &t), &lp) {
                io.errf(format_args!("ln: '{}' and '{}' are the same file\n", t, lp_disp));
                st = 1;
                continue;
            }
            if interactive {
                if !confirm_prompt(io, &format!("ln: replace '{}'? ", lp_disp)) {
                    st = 1;
                    continue;
                }
                let _ = fs::remove_file(&lp).or_else(|_| fs::remove_dir(&lp));
            } else if force {
                let _ = fs::remove_file(&lp).or_else(|_| fs::remove_dir(&lp));
            }
        }
        let mut shown_target = t.clone();
        let res = if sym {
            let targ_str = if relative {
                let abs_t = lexical_abs(&path::resolve(cwd, &t));
                let abs_l_dir = lp.parent().map(lexical_abs).unwrap_or_else(|| lexical_abs(cwd));
                let rel = rel_path(&abs_l_dir, &abs_t)
                    .map(|r| r.to_string_lossy().replace('\\', "/"))
                    .unwrap_or_else(|| t.clone());
                shown_target = rel.clone();
                rel
            } else if t.starts_with("/tmp") || (t.len() >= 2 && t.starts_with('/') && t.as_bytes()[1].is_ascii_alphabetic() && (t.len() == 2 || t.as_bytes()[2] == b'/')) {
                path::to_native(&t)
            } else {
                t.clone()
            };
            make_symlink(Path::new(&targ_str), &lp)
        } else {
            fs::hard_link(tp_opt.as_ref().unwrap(), &lp)
        };
        match res {
            Ok(()) => {
                if verbose {
                    let arrow = if sym { "->" } else { "=>" };
                    io.outf(format_args!("'{}' {} '{}'\n", lp_disp, arrow, shown_target));
                }
            }
            Err(e) => {
                io.errf(format_args!("ln: failed to create link '{}': {}\n", lp_disp, io_err(&e)));
                st = 1;
            }
        }
    }
    st
}

// ========================================================================= ls

#[derive(Clone, Copy)]
struct LsOpts {
    all: bool,
    almost_all: bool,
    long: bool,
    omit_owner: bool,
    omit_group: bool,
    numeric_ids: bool,
    deref: bool,
    recursive: bool,
    reverse: bool,
    sort_time: bool,
    sort_size: bool,
    sort_version: bool,
    sort_ext: bool,
    time_kind: char, // 'm', 'u' (atime), 'c' (ctime)
    no_sort: bool,
    human: bool,
    dir_only: bool,
    classify: bool,
    slash_dir: bool,
    group_dirs_first: bool,
}

fn ls_time_of(m: &fs::Metadata, kind: char) -> SystemTime {
    match kind {
        'u' => m.accessed().or_else(|_| m.modified()).unwrap_or(UNIX_EPOCH),
        'c' => {
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                let ct = m.ctime();
                if ct >= 0 { UNIX_EPOCH + Duration::from_secs(ct as u64) } else { UNIX_EPOCH }
            }
            #[cfg(not(unix))]
            {
                m.created().or_else(|_| m.modified()).unwrap_or(UNIX_EPOCH)
            }
        }
        _ => m.modified().unwrap_or(UNIX_EPOCH),
    }
}

fn cmp_version(a: &str, b: &str) -> std::cmp::Ordering {
    let (ab, bb) = (a.as_bytes(), b.as_bytes());
    let (mut i, mut j) = (0, 0);
    while i < ab.len() && j < bb.len() {
        if ab[i].is_ascii_digit() && bb[j].is_ascii_digit() {
            let (mut i2, mut j2) = (i, j);
            while i2 < ab.len() && ab[i2].is_ascii_digit() { i2 += 1; }
            while j2 < bb.len() && bb[j2].is_ascii_digit() { j2 += 1; }
            let sa = &ab[i..i2];
            let sb = &bb[j..j2];
            let za = sa.iter().position(|&c| c != b'0').unwrap_or(sa.len());
            let zb = sb.iter().position(|&c| c != b'0').unwrap_or(sb.len());
            let ord = (sa.len() - za).cmp(&(sb.len() - zb)).then_with(|| sa[za..].cmp(&sb[zb..]));
            if ord != std::cmp::Ordering::Equal {
                return ord;
            }
            i = i2;
            j = j2;
        } else {
            let ord = ab[i].cmp(&bb[j]);
            if ord != std::cmp::Ordering::Equal {
                return ord;
            }
            i += 1;
            j += 1;
        }
    }
    ab.len().cmp(&bb.len())
}

fn ext_of(name: &str) -> &str {
    match name.rfind('.') {
        Some(pos) if pos > 0 => &name[pos + 1..],
        _ => "",
    }
}

/// GNU `ls -lh` / `du -h` ceiling rounding (e.g. 1024 -> 1.0K, 1025 -> 1.1K, 577786 -> 565K).
fn human_size(n: u64) -> String {
    if n < 1024 {
        return format!("{}", n);
    }
    const UNITS: &[char] = &['K', 'M', 'G', 'T', 'P', 'E'];
    let mut unit_sz: u128 = 1024;
    let nv = n as u128;
    for &u in UNITS {
        let tenths = (nv * 10 + unit_sz - 1) / unit_sz;
        if tenths < 100 {
            return format!("{}.{}{}", tenths / 10, tenths % 10, u);
        }
        let whole = (nv + unit_sz - 1) / unit_sz;
        if whole < 1024 || u == 'E' {
            return format!("{}{}", whole, u);
        }
        unit_sz *= 1024;
    }
    format!("{}E", nv / (1u128 << 60))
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

fn fmt_ls_entry(name: &str, p: &Path, opts: LsOpts, now_secs: i64, ids: &mut LsIdCache) -> String {
    let meta = if opts.deref {
        fs::metadata(p).or_else(|_| fs::symlink_metadata(p)).ok()
    } else {
        fs::symlink_metadata(p).ok()
    };
    let suffix = if opts.classify {
        match meta.as_ref() {
            Some(m) if m.file_type().is_symlink() => "@",
            Some(m) if m.file_type().is_dir() => "/",
            Some(m) => {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    if m.permissions().mode() & 0o111 != 0 { "*" } else { "" }
                }
                #[cfg(not(unix))]
                {
                    let _ = m;
                    if is_win_exe(name) { "*" } else { "" }
                }
            }
            None => "",
        }
    } else if opts.slash_dir {
        if meta.as_ref().map(|m| m.is_dir()).unwrap_or(false) { "/" } else { "" }
    } else {
        ""
    };
    if !opts.long {
        return format!("{}{}", name, suffix);
    }
    let _ = &ids;
    let (ftype, perms, nlink, owner_s, group_s, sz, mtime) = match meta {
        Some(m) => {
            let ft = m.file_type();
            let tc = if ft.is_symlink() { 'l' } else if ft.is_dir() { 'd' } else { '-' };
            #[cfg(unix)]
            let (ps, nl, ow, gr) = {
                use std::os::unix::fs::{MetadataExt, PermissionsExt};
                let ow = if opts.numeric_ids { m.uid().to_string() } else { ids.user(m.uid()) };
                let gr = if opts.numeric_ids { m.gid().to_string() } else { ids.group(m.gid()) };
                (format_unix_perms(m.permissions().mode()), m.nlink(), ow, gr)
            };
            #[cfg(not(unix))]
            let (ps, nl, ow, gr) = {
                let ro = m.permissions().readonly();
                let exe = is_win_exe(name);
                let s = if ft.is_dir() || exe {
                    if ro { "r-xr-xr-x" } else { "rwxr-xr-x" }
                } else if ro {
                    "r--r--r--"
                } else {
                    "rw-r--r--"
                };
                let ow = if opts.numeric_ids { "0".to_string() } else { "user".to_string() };
                let gr = if opts.numeric_ids { "0".to_string() } else { "user".to_string() };
                (s.to_string(), 1u64, ow, gr)
            };
            let mt = ls_time_of(&m, opts.time_kind).duration_since(UNIX_EPOCH).ok().map(|d| d.as_secs() as i64).unwrap_or(0);
            (tc, ps, nl, ow, gr, m.len(), mt)
        }
        None => ('?', "?????????".to_string(), 1u64, "user".to_string(), "user".to_string(), 0, 0),
    };
    let (tz_off, _, _) = sys_ops::resolve_tz_at(None, false, mtime);
    let local = mtime + tz_off;
    let days = local.div_euclid(86400);
    let rem = local.rem_euclid(86400);
    let (yr, mo, d) = sys_ops::civil_from_days(days);
    let h = rem / 3600;
    let mi = (rem % 3600) / 60;
    const MON: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    let time_s = if (now_secs - mtime).abs() > 180 * 86400 {
        format!("{} {:2} {:>5}", MON[(mo - 1) as usize], d, yr)
    } else {
        format!("{} {:2} {:02}:{:02}", MON[(mo - 1) as usize], d, h, mi)
    };
    let size_s = if opts.human { format!("{:>5}", human_size(sz)) } else { format!("{:>8}", sz) };
    let link_tail = if ftype == 'l' && !opts.deref {
        fs::read_link(p).map(|t| format!(" -> {}", t.to_string_lossy())).unwrap_or_default()
    } else {
        String::new()
    };
    let mut id_cols = String::new();
    if !opts.omit_owner {
        id_cols.push(' ');
        id_cols.push_str(&owner_s);
    }
    if !opts.omit_group {
        id_cols.push(' ');
        id_cols.push_str(&group_s);
    }
    format!("{}{} {}{} {} {} {}{}{}", ftype, perms, nlink, id_cols, size_s, time_s, name, suffix, link_tail)
}

fn sort_ls_entries(entries: &mut [(String, PathBuf, bool, u64, SystemTime)], opts: LsOpts) {
    if opts.no_sort {
        return;
    }
    crate::applets::sort_cold(entries, |a, b| {
        let ord = if opts.group_dirs_first && a.2 != b.2 {
            b.2.cmp(&a.2)
        } else if opts.sort_time {
            b.4.cmp(&a.4).then_with(|| a.0.cmp(&b.0))
        } else if opts.sort_size {
            b.3.cmp(&a.3).then_with(|| a.0.cmp(&b.0))
        } else if opts.sort_version {
            cmp_version(&a.0, &b.0).then_with(|| a.0.cmp(&b.0))
        } else if opts.sort_ext {
            ext_of(&a.0).cmp(ext_of(&b.0)).then_with(|| a.0.cmp(&b.0))
        } else {
            a.0.cmp(&b.0)
        };
        if opts.reverse { ord.reverse() } else { ord }
    });
}

#[allow(clippy::too_many_arguments)]
fn list_dir(disp: &str, p: &Path, opts: LsOpts, show_hdr: bool, first: &mut bool, out: &mut String, io: &Io, now_secs: i64, ids: &mut LsIdCache) -> i32 {
    let rd = match fs::read_dir(p) {
        Ok(r) => r,
        Err(e) => {
            io.errf(format_args!("ls: cannot open directory '{}': {}\n", disp, io_err(&e)));
            return 2;
        }
    };
    let mut entries: Vec<(String, PathBuf, bool, u64, SystemTime)> = Vec::new();
    if opts.all {
        let m = fs::metadata(p).ok();
        let mt = m.as_ref().map(|x| ls_time_of(x, opts.time_kind)).unwrap_or(UNIX_EPOCH);
        entries.push((".".into(), p.to_path_buf(), true, 0, mt));
        entries.push(("..".into(), p.join(".."), true, 0, mt));
    }
    for ent in rd.flatten() {
        let name = ent.file_name().to_string_lossy().to_string();
        if !opts.all && !opts.almost_all && name.starts_with('.') {
            continue;
        }
        let ep = ent.path();
        let m = if opts.deref {
            fs::metadata(&ep).or_else(|_| fs::symlink_metadata(&ep)).ok()
        } else {
            fs::symlink_metadata(&ep).ok()
        };
        let is_dir = m.as_ref().map(|x| x.is_dir()).unwrap_or(false);
        let sz = m.as_ref().map(|x| x.len()).unwrap_or(0);
        let mt = m.as_ref().map(|x| ls_time_of(x, opts.time_kind)).unwrap_or(UNIX_EPOCH);
        entries.push((name, ep, is_dir, sz, mt));
    }
    sort_ls_entries(&mut entries, opts);
    if show_hdr || opts.recursive {
        if !*first {
            out.push('\n');
        }
        *first = false;
        out.push_str(disp);
        out.push_str(":\n");
    } else {
        *first = false;
    }
    if opts.long {
        #[cfg(unix)]
        let total_blocks: u64 = {
            use std::os::unix::fs::MetadataExt;
            entries
                .iter()
                .map(|(_, ep, _, _, _)| {
                    let m = if opts.deref {
                        fs::metadata(ep).or_else(|_| fs::symlink_metadata(ep)).ok()
                    } else {
                        fs::symlink_metadata(ep).ok()
                    };
                    m.map(|x| (x.blocks() + 1) / 2).unwrap_or(0)
                })
                .sum()
        };
        #[cfg(not(unix))]
        let total_blocks: u64 = entries.iter().map(|e| (e.3 + 1023) / 1024).sum();
        out.push_str(&format!("total {}\n", total_blocks));
    }
    for (name, ep, _, _, _) in &entries {
        out.push_str(&fmt_ls_entry(name, ep, opts, now_secs, ids));
        out.push('\n');
    }
    let mut st = 0;
    if opts.recursive {
        for (name, ep, is_dir, _, _) in &entries {
            if *is_dir && name != "." && name != ".." {
                let sub_disp = if disp.ends_with('/') { format!("{}{}", disp, name) } else { format!("{}/{}", disp, name) };
                let r = list_dir(&sub_disp, ep, opts, true, first, out, io, now_secs, ids);
                if r != 0 { st = r; }
            }
        }
    }
    st
}

#[inline(never)]
pub fn ls(args: &[String], io: &Io, cwd: &Path) -> i32 {
    let mut opts = LsOpts {
        all: false, almost_all: false, long: false, omit_owner: false, omit_group: false,
        numeric_ids: false, deref: false, recursive: false, reverse: false,
        sort_time: false, sort_size: false, sort_version: false, sort_ext: false,
        time_kind: 'm', no_sort: false, human: false, dir_only: false,
        classify: false, slash_dir: false, group_dirs_first: false,
    };
    let mut targets = Vec::new();
    let mut done = false;
    for a in args {
        if !done && a == "--" {
            done = true;
        } else if !done && a.starts_with('-') && a.len() > 1 {
            match a.as_str() {
                "--all" => opts.all = true,
                "--almost-all" => opts.almost_all = true,
                "--recursive" => opts.recursive = true,
                "--reverse" => opts.reverse = true,
                "--human-readable" => opts.human = true,
                "--directory" => opts.dir_only = true,
                "--classify" => opts.classify = true,
                "--dereference" => opts.deref = true,
                "--numeric-uid-gid" => { opts.long = true; opts.numeric_ids = true; }
                "--group-directories-first" => opts.group_dirs_first = true,
                "--color=never" | "--color=auto" => {}
                "--color" | "--color=always" => {
                    io.errf(format_args!("ls: unsupported option '{}'\n", a));
                    return 2;
                }
                s if s.starts_with("--color=") => {
                    io.errf(format_args!("ls: invalid argument '{}' for '--color'\n", &s[8..]));
                    return 2;
                }
                s if s.starts_with("--time-style") || s.starts_with("--quoting-style") || s == "--full-time" => {
                    io.errf(format_args!("ls: unsupported option '{}'\n", s));
                    return 2;
                }
                s if !s.starts_with("--") => {
                    for c in s[1..].chars() {
                        match c {
                            'a' => opts.all = true,
                            'A' => opts.almost_all = true,
                            'l' => opts.long = true,
                            'g' => { opts.long = true; opts.omit_owner = true; }
                            'o' => { opts.long = true; opts.omit_group = true; }
                            'n' => { opts.long = true; opts.numeric_ids = true; }
                            'G' => opts.omit_group = true,
                            'L' => opts.deref = true,
                            '1' => {} // default output is already one entry per line
                            'v' => opts.sort_version = true,
                            'X' => opts.sort_ext = true,
                            'u' => { opts.time_kind = 'u'; if !opts.long { opts.sort_time = true; } }
                            'c' => { opts.time_kind = 'c'; if !opts.long { opts.sort_time = true; } }
                            'R' => opts.recursive = true,
                            'r' => opts.reverse = true,
                            't' => opts.sort_time = true,
                            'S' => opts.sort_size = true,
                            'U' | 'f' => { opts.no_sort = true; if c == 'f' { opts.all = true; } }
                            'h' => opts.human = true,
                            'd' => opts.dir_only = true,
                            'F' => opts.classify = true,
                            'p' => opts.slash_dir = true,
                            'C' | 'x' | 'm' | 'q' | 'b' | 'i' | 's' | 'H' | 'k' => {
                                io.errf(format_args!("ls: unsupported option '-{}'\n", c));
                                return 2;
                            }
                            _ => {
                                io.errf(format_args!("ls: invalid option -- '{}'\n", c));
                                return 2;
                            }
                        }
                    }
                }
                _ => {
                    io.errf(format_args!("ls: unrecognized option '{}'\n", a));
                    return 2;
                }
            }
        } else {
            targets.push(a.clone());
        }
    }
    if targets.is_empty() {
        targets.push(".".into());
    }
    let now_secs = SystemTime::now().duration_since(UNIX_EPOCH).ok().map(|d| d.as_secs() as i64).unwrap_or(0);
    let multi = targets.len() > 1;
    let mut out = String::new();
    let mut st = 0;
    let mut files: Vec<(String, PathBuf, bool, u64, SystemTime)> = Vec::new();
    let mut dirs: Vec<(String, PathBuf, bool, u64, SystemTime)> = Vec::new();
    for t in &targets {
        let p = path::resolve(cwd, t);
        let mres = if opts.deref {
            fs::metadata(&p).or_else(|_| fs::symlink_metadata(&p))
        } else {
            fs::symlink_metadata(&p)
        };
        match mres {
            Err(e) => {
                io.errf(format_args!("ls: cannot access '{}': {}\n", t, io_err(&e)));
                st = 2;
            }
            Ok(m) => {
                let is_dir = if m.file_type().is_symlink() {
                    !opts.long && fs::metadata(&p).map(|x| x.is_dir()).unwrap_or(false)
                } else {
                    m.is_dir()
                };
                let sz = m.len();
                let mt = ls_time_of(&m, opts.time_kind);
                if is_dir && !opts.dir_only {
                    dirs.push((t.clone(), p, true, sz, mt));
                } else {
                    files.push((t.clone(), p, is_dir, sz, mt));
                }
            }
        }
    }
    sort_ls_entries(&mut files, opts);
    sort_ls_entries(&mut dirs, opts);
    let mut first = true;
    let mut ids = LsIdCache::default();
    for (name, p, _, _, _) in &files {
        out.push_str(&fmt_ls_entry(name, p, opts, now_secs, &mut ids));
        out.push('\n');
        first = false;
    }
    for (disp, p, _, _, _) in &dirs {
        let r = list_dir(disp, p, opts, multi || !files.is_empty(), &mut first, &mut out, io, now_secs, &mut ids);
        if r != 0 { st = r; }
    }
    if !out.is_empty() && !io.out(&out) {
        return 141;
    }
    st
}

// ========================================================================= realpath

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

#[inline(never)]
pub fn realpath(args: &[String], io: &Io, cwd: &Path) -> i32 {
    let (mut must_exist, mut no_symlinks, mut logical, mut quiet, mut zero) = (false, false, false, false, false);
    let mut rel_to: Option<String> = None;
    let mut rel_base_arg: Option<String> = None;
    let mut paths = Vec::new();
    let mut done = false;
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        if !done && a == "--" { done = true; }
        else if !done && a.starts_with('-') && a.len() > 1 {
            if a == "-e" || a == "--canonicalize-existing" { must_exist = true; }
            else if a == "-m" || a == "--canonicalize-missing" { must_exist = false; }
            else if a == "-s" || a == "--no-symlinks" || a == "--strip" { no_symlinks = true; logical = false; }
            else if a == "-q" || a == "--quiet" { quiet = true; }
            else if a == "-z" || a == "--zero" { zero = true; }
            else if let Some(v) = a.strip_prefix("--relative-to=") { rel_to = Some(v.to_string()); }
            else if a == "--relative-to" { i += 1; rel_to = args.get(i).cloned(); }
            else if let Some(v) = a.strip_prefix("--relative-base=") { rel_base_arg = Some(v.to_string()); }
            else if a == "--relative-base" { i += 1; rel_base_arg = args.get(i).cloned(); }
            else if a == "-P" || a == "--physical" { logical = false; }
            else if a == "-L" || a == "--logical" { logical = true; no_symlinks = false; }
            else if !a.starts_with("--") {
                for c in a[1..].chars() {
                    match c {
                        'e' => must_exist = true,
                        'm' => must_exist = false,
                        's' => { no_symlinks = true; logical = false; }
                        'q' => quiet = true,
                        'z' => zero = true,
                        'P' => logical = false,
                        'L' => { logical = true; no_symlinks = false; }
                        _ => {
                            io.errf(format_args!("realpath: invalid option -- '{}'\n", c));
                            return 1;
                        }
                    }
                }
            } else {
                io.errf(format_args!("realpath: unrecognized option '{}'\n", a));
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
    let resolve_one = |s: &str| -> Result<PathBuf, std::io::Error> {
        if s.is_empty() {
            return Err(std::io::Error::from(std::io::ErrorKind::NotFound));
        }
        let abs = path::resolve(cwd, s);
        if no_symlinks {
            return Ok(lexical_abs(&abs));
        }
        // -L (--logical): resolve '..' lexically before dereferencing symlinks
        let target = if logical { lexical_abs(&abs) } else { abs };
        match fs::canonicalize(&target) {
            Ok(c) => {
                // strip \\?\ prefix on Windows
                let cs = c.to_string_lossy();
                Ok(PathBuf::from(cs.strip_prefix(r"\\?\").unwrap_or(&cs)))
            }
            Err(_e) if !must_exist => {
                // Resolve symlinks component-by-component (including dangling targets) using a Vec stack
                let mut stack: Vec<std::ffi::OsString> = Vec::new();
                let mut resolved = PathBuf::new();
                for c in target.components() {
                    match c {
                        Component::Prefix(pr) => resolved.push(pr.as_os_str()),
                        Component::RootDir => resolved.push(c.as_os_str()),
                        Component::CurDir => {}
                        Component::ParentDir => stack.push("..".into()),
                        Component::Normal(n) => stack.push(n.to_os_string()),
                    }
                }
                stack.reverse();
                let mut hops = 0u32;
                while let Some(part) = stack.pop() {
                    if part == "." {
                        continue;
                    }
                    if part == ".." {
                        resolved.pop();
                        continue;
                    }
                    resolved.push(&part);
                    if let Ok(m) = fs::symlink_metadata(&resolved) {
                        if m.file_type().is_symlink() {
                            hops += 1;
                            if hops > 40 {
                                return Err(std::io::Error::new(std::io::ErrorKind::Other, "Too many levels of symbolic links"));
                            }
                            if let Ok(link_target) = fs::read_link(&resolved) {
                                let base = stack.len();
                                if link_target.is_absolute() {
                                    resolved.clear();
                                    for c in link_target.components() {
                                        match c {
                                            Component::Prefix(pr) => resolved.push(pr.as_os_str()),
                                            Component::RootDir => resolved.push(c.as_os_str()),
                                            Component::CurDir => {}
                                            Component::ParentDir => stack.push("..".into()),
                                            Component::Normal(n) => stack.push(n.to_os_string()),
                                        }
                                    }
                                } else {
                                    resolved.pop();
                                    for c in link_target.components() {
                                        match c {
                                            Component::CurDir => {}
                                            Component::ParentDir => stack.push("..".into()),
                                            Component::Normal(n) => stack.push(n.to_os_string()),
                                            _ => {}
                                        }
                                    }
                                }
                                stack[base..].reverse();
                            }
                        }
                    }
                }
                if let Ok(c) = fs::canonicalize(&resolved) {
                    let cs = c.to_string_lossy();
                    return Ok(PathBuf::from(cs.strip_prefix(r"\\?\").unwrap_or(&cs)));
                }
                Ok(resolved)
            }
            Err(e) => Err(e),
        }
    };
    let rel_to_dir = match rel_to {
        Some(ref r) => resolve_one(r).ok(),
        None => None,
    };
    let rel_base_dir = match rel_base_arg {
        Some(ref r) => resolve_one(r).ok(),
        None => None,
    };
    let effective_rel_to = rel_to_dir.as_ref().or(rel_base_dir.as_ref());
    let mut out = String::new();
    let mut st = 0;
    for p in paths {
        match resolve_one(&p) {
            Ok(res) => {
                let under_base = match rel_base_dir {
                    Some(ref rb) => res.starts_with(rb),
                    None => true,
                };
                let s = if under_base {
                    if let Some(base) = effective_rel_to {
                        if let Some(rp) = rel_path(base, &res) {
                            rp.to_string_lossy().replace('\\', "/")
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
                    io.errf(format_args!("realpath: {}: {}\n", p, io_err(&e)));
                }
                st = 1;
            }
        }
    }
    if !out.is_empty() && !io.out(&out) {
        return 141;
    }
    st
}

// ========================================================================= mktemp

#[inline(never)]
pub fn mktemp(args: &[String], io: &Io, cwd: &Path) -> i32 {
    let (mut is_dir, mut dry_run, mut quiet) = (false, false, false);
    let mut tmpdir: Option<String> = None;
    let mut suffix = String::new();
    let mut tmpl: Option<String> = None;
    let mut i = 0;
    let mut done = false;
    while i < args.len() {
        let a = args[i].as_str();
        if !done && a == "--" { done = true; }
        else if !done && (a == "-d" || a == "--directory") { is_dir = true; }
        else if !done && (a == "-u" || a == "--dry-run") { dry_run = true; }
        else if !done && (a == "-q" || a == "--quiet") { quiet = true; }
        else if !done && a == "-t" { if tmpdir.is_none() { tmpdir = Some(String::new()); } }
        else if !done && (a == "-p" || a == "--tmpdir") {
            if i + 1 < args.len() && !args[i + 1].starts_with('-') {
                i += 1;
                tmpdir = Some(args[i].clone());
            } else {
                tmpdir = Some(String::new());
            }
        } else if !done && a.starts_with("--tmpdir=") {
            tmpdir = Some(a["--tmpdir=".len()..].to_string());
        } else if !done && a.starts_with("--suffix=") {
            suffix = a["--suffix=".len()..].to_string();
        } else if !done && a == "--suffix" {
            i += 1;
            if let Some(v) = args.get(i) { suffix = v.clone(); }
        } else if !done && a.starts_with("--") {
            io.errf(format_args!("mktemp: unrecognized option '{}'\n", a));
            return 1;
        } else if !done && a.starts_with('-') && a.len() > 1 {
            for c in a[1..].chars() {
                match c {
                    'd' => is_dir = true,
                    'u' => dry_run = true,
                    'q' => quiet = true,
                    't' => if tmpdir.is_none() { tmpdir = Some(String::new()); },
                    _ => {
                        io.errf(format_args!("mktemp: invalid option -- '{}'\n", c));
                        return 1;
                    }
                }
            }
        } else {
            tmpl = Some(a.to_string());
        }
        i += 1;
    }

    let default_tmp = || -> PathBuf {
        std::env::var_os("TMPDIR")
            .filter(|v| !v.is_empty())
            .map(|v| path::resolve(cwd, &v.to_string_lossy()))
            .unwrap_or_else(std::env::temp_dir)
    };

    let is_abs_tmpl = |s: &str| -> bool {
        s.starts_with('/')
            || (path::IS_WIN && (s.starts_with('\\') || (s.len() >= 2 && s.as_bytes()[0].is_ascii_alphabetic() && s.as_bytes()[1] == b':')))
    };

    let (base_dir, template, rel_disp_prefix): (PathBuf, String, Option<String>) = match (tmpl, tmpdir) {
        (None, None) => (default_tmp(), "tmp.XXXXXXXXXX".to_string(), None),
        (None, Some(d)) => (if d.is_empty() { default_tmp() } else { path::resolve(cwd, &d) }, "tmp.XXXXXXXXXX".to_string(), None),
        (Some(t), None) => {
            if t.contains('/') || (path::IS_WIN && t.contains('\\')) {
                let rel_pfx = if !is_abs_tmpl(&t) {
                    let norm = t.replace('\\', "/");
                    norm.rsplit_once('/').map(|(d, _)| format!("{}/", d))
                } else {
                    None
                };
                let p = path::resolve(cwd, &t);
                let dir = p.parent().map(|x| x.to_path_buf()).unwrap_or_else(|| cwd.to_path_buf());
                let name = p.file_name().map(|x| x.to_string_lossy().to_string()).unwrap_or(t);
                (dir, name, rel_pfx)
            } else {
                // R14: bare relative template `mktemp tmpXXXXXX` outputs relative path
                (cwd.to_path_buf(), t, Some(String::new()))
            }
        }
        (Some(t), Some(d)) => {
            let dir = if d.is_empty() { default_tmp() } else { path::resolve(cwd, &d) };
            (dir, t, None)
        }
    };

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
        if !quiet {
            io.errf(format_args!("mktemp: too few X's in template '{}'\n", template));
        }
        return 1;
    }
    let prefix = &template[..start];
    let tail = format!("{}{}", &template[end..], suffix);
    let xlen = end - start;

    for _ in 0..256 {
        let rand_part = crate::shell::random_alnum(xlen);
        let fname = format!("{}{}{}", prefix, rand_part, tail);
        let candidate = base_dir.join(&fname);
        let disp_out = || match rel_disp_prefix {
            Some(ref pfx) => format!("{}{}", pfx, fname),
            None => path::to_posix(&candidate),
        };
        if dry_run {
            if !candidate.exists() {
                io.outf(format_args!("{}\n", disp_out()));
                return 0;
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
                io.outf(format_args!("{}\n", disp_out()));
                return 0;
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => {
                if !quiet {
                    io.errf(format_args!("mktemp: failed to create via template '{}': {}\n", template, io_err(&e)));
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
    let s = s.trim();
    if s.is_empty() { return None; }
    let (num, mult) = if let Some(r) = s.strip_suffix("KB") { (r, 1000u64) }
        else if let Some(r) = s.strip_suffix("MB") { (r, 1_000_000) }
        else if let Some(r) = s.strip_suffix("GB") { (r, 1_000_000_000) }
        else if let Some(r) = s.strip_suffix('K').or_else(|| s.strip_suffix('k')) { (r, 1024) }
        else if let Some(r) = s.strip_suffix('M').or_else(|| s.strip_suffix('m')) { (r, 1024 * 1024) }
        else if let Some(r) = s.strip_suffix('G').or_else(|| s.strip_suffix('g')) { (r, 1024 * 1024 * 1024) }
        else if let Some(r) = s.strip_suffix('B').or_else(|| s.strip_suffix('b')) { (r, 1) }
        else { (s, 1) };
    let n = if num.is_empty() { 1 } else { num.parse::<u64>().ok()? };
    n.checked_mul(mult).filter(|&v| v > 0)
}

#[allow(clippy::too_many_arguments)]
fn du_walk(
    disp: &str,
    p: &Path,
    depth: usize,
    max_depth: Option<usize>,
    all: bool,
    apparent: bool,
    inodes: bool,
    deref: bool,
    block_size: u64,
    human: bool,
    sep: char,
    ancestors: &mut Vec<PathBuf>,
    out: &mut String,
    io: &Io,
    st: &mut i32,
) -> u64 {
    if depth >= 256 {
        io.errf(format_args!("du: maximum directory nesting exceeded at '{}'\n", disp));
        *st = 1;
        return 0;
    }
    let meta = if deref { fs::metadata(p) } else { fs::symlink_metadata(p) };
    let meta = match meta {
        Ok(m) => m,
        Err(e) => {
            io.errf(format_args!("du: cannot access '{}': {}\n", disp, io_err(&e)));
            *st = 1;
            return 0;
        }
    };
    let own_units = if inodes {
        1u64
    } else if meta.is_dir() {
        if apparent {
            meta.len()
        } else {
            0
        }
    } else if apparent {
        meta.len()
    } else {
        // round up to 4096-byte allocation blocks (closest approximation on Windows/Linux)
        ((meta.len() + 4095) / 4096) * 4096
    };
    let mut total = own_units;
    let is_dir = meta.is_dir() && (!meta.file_type().is_symlink() || deref);
    if is_dir {
        let canon = if deref { fs::canonicalize(p).ok() } else { None };
        if let Some(ref c) = canon {
            if ancestors.contains(c) {
                io.errf(format_args!("du: warning: circular directory structure at '{}'\n", disp));
                *st = 1;
                return 0;
            }
            ancestors.push(c.clone());
        }
        match fs::read_dir(p) {
            Ok(rd) => {
                let mut ents: Vec<_> = rd.flatten().collect();
                crate::applets::sort_dir_entries(&mut ents);
                for ent in ents {
                    let name = ent.file_name().to_string_lossy().to_string();
                    let child_disp = if disp.ends_with('/') { format!("{}{}", disp, name) } else { format!("{}/{}", disp, name) };
                    total += du_walk(&child_disp, &ent.path(), depth + 1, max_depth, all, apparent, inodes, deref, block_size, human, sep, ancestors, out, io, st);
                }
            }
            Err(e) => {
                io.errf(format_args!("du: cannot read directory '{}': {}\n", disp, io_err(&e)));
                *st = 1;
            }
        }
        if canon.is_some() {
            ancestors.pop();
        }
    }
    let show = (is_dir || all || depth == 0) && max_depth.map_or(true, |md| depth <= md);
    if show {
        let val = if inodes {
            if human { human_size(total) } else { format!("{}", total) }
        } else if human {
            human_size(total)
        } else {
            let units = if total == 0 { 0 } else { (total + block_size - 1) / block_size };
            format!("{}", units)
        };
        out.push_str(&format!("{}\t{}{}", val, disp, sep));
    }
    total
}

#[inline(never)]
pub fn du(args: &[String], io: &Io, cwd: &Path) -> i32 {
    let (mut all, mut apparent, mut inodes, mut human, mut total_flag, mut deref, mut zero) = (false, false, false, false, false, false, false);
    let mut max_depth: Option<usize> = None;
    let mut block_size: u64 = 1024;
    let mut paths = Vec::new();
    let mut done = false;
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        if !done && a == "--" { done = true; }
        else if !done && a.starts_with('-') && a.len() > 1 {
            if a == "--summarize" { max_depth = Some(0); }
            else if a == "--all" { all = true; }
            else if a == "--apparent-size" { apparent = true; }
            else if a == "--inodes" { inodes = true; }
            else if a == "--human-readable" { human = true; }
            else if a == "--total" { total_flag = true; }
            else if a == "--dereference" { deref = true; }
            else if a == "--null" { zero = true; }
            else if a == "--bytes" { apparent = true; block_size = 1; }
            else if let Some(v) = a.strip_prefix("--max-depth=") {
                match v.parse::<usize>() {
                    Ok(n) => max_depth = Some(n),
                    Err(_) => {
                        io.errf(format_args!("du: invalid maximum depth '{}'\n", v));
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
                        io.errf(format_args!("du: invalid maximum depth '{}'\n", v));
                        return 1;
                    }
                }
            }
            else if let Some(v) = a.strip_prefix("--block-size=") {
                match parse_block_size(v) {
                    Some(bs) => block_size = bs,
                    None => {
                        io.errf(format_args!("du: invalid --block-size argument '{}'\n", v));
                        return 1;
                    }
                }
            } else if a == "--block-size" {
                i += 1;
                let v = args.get(i).map(|s| s.as_str()).unwrap_or("");
                match parse_block_size(v) {
                    Some(bs) => block_size = bs,
                    None => {
                        io.errf(format_args!("du: invalid --block-size argument '{}'\n", v));
                        return 1;
                    }
                }
            } else if !a.starts_with("--") {
                let bs = a.as_bytes();
                let mut k = 1;
                while k < bs.len() {
                    match bs[k] {
                        b's' => max_depth = Some(0),
                        b'a' => all = true,
                        b'h' => human = true,
                        b'k' => block_size = 1024,
                        b'm' => block_size = 1024 * 1024,
                        b'b' => { apparent = true; block_size = 1; }
                        b'c' => total_flag = true,
                        b'L' => deref = true,
                        b'0' => zero = true,
                        b'd' => {
                            let v = if k + 1 < bs.len() { &a[k + 1..] } else { i += 1; args.get(i).map(|s| s.as_str()).unwrap_or("") };
                            match v.parse::<usize>() {
                                Ok(n) => max_depth = Some(n),
                                Err(_) => {
                                    io.errf(format_args!("du: invalid maximum depth '{}'\n", v));
                                    return 1;
                                }
                            }
                            break;
                        }
                        b'B' => {
                            let v = if k + 1 < bs.len() { &a[k + 1..] } else { i += 1; args.get(i).map(|s| s.as_str()).unwrap_or("") };
                            match parse_block_size(v) {
                                Some(b) => block_size = b,
                                None => {
                                    io.errf(format_args!("du: invalid -B argument '{}'\n", v));
                                    return 1;
                                }
                            }
                            break;
                        }
                        c => {
                            io.errf(format_args!("du: invalid option -- '{}'\n", c as char));
                            return 1;
                        }
                    }
                    k += 1;
                }
            } else {
                io.errf(format_args!("du: unrecognized option '{}'\n", a));
                return 1;
            }
        } else {
            paths.push(a.to_string());
        }
        i += 1;
    }
    if paths.is_empty() {
        paths.push(".".into());
    }
    let sep = if zero { '\0' } else { '\n' };
    let mut out = String::new();
    let mut st = 0;
    let mut grand = 0u64;
    let mut ancestors = Vec::new();
    for p in paths {
        let rp = path::resolve(cwd, &p);
        grand += du_walk(&p, &rp, 0, max_depth, all, apparent, inodes, deref, block_size, human, sep, &mut ancestors, &mut out, io, &mut st);
    }
    if total_flag {
        let val = if inodes {
            if human { human_size(grand) } else { format!("{}", grand) }
        } else if human {
            human_size(grand)
        } else {
            format!("{}", (grand + block_size - 1) / block_size)
        };
        out.push_str(&format!("{}\ttotal{}", val, sep));
    }
    if !out.is_empty() && !io.out(&out) {
        return 141;
    }
    st
}

// Keep File import used cleanly if needed
#[allow(dead_code)]
fn _touch_file_type_check(_: File) {}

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
}
