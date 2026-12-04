//! Lean, zero-extra-dep, in-process filesystem applets:
//! `mkdir`, `rm`, `rmdir`, `cp`, `mv`, `touch`, `ls`, `ln`, `realpath`, `mktemp`, `du`.
use crate::applets::sys_ops;
use crate::path;
use crate::shell::Io;
use std::fs::{self, File, OpenOptions};
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

fn io_err(e: &std::io::Error) -> String {
    crate::shell::io_err_text(e)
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

// ========================================================================= mkdir

fn parse_octal_mode(s: &str) -> Option<u32> {
    let s = s.trim();
    if !s.is_empty() && s.bytes().all(|b| matches!(b, b'0'..=b'7')) {
        u32::from_str_radix(s, 8).ok()
    } else {
        None
    }
}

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
                            io.err(&format!("mkdir: invalid option -- '{}'\n", c as char));
                            return 1;
                        }
                    }
                    k += 1;
                }
            } else {
                io.err(&format!("mkdir: unrecognized option '{}'\n", a));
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
        let r = if parents { fs::create_dir_all(&p) } else { fs::create_dir(&p) };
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
                    io.out(&format!("mkdir: created directory '{}'\n", d));
                }
            }
            Err(e) => {
                io.err(&format!("mkdir: cannot create directory '{}': {}\n", d, io_err(&e)));
                st = 1;
            }
        }
    }
    st
}

// ========================================================================= rmdir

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
                                io.err(&format!("rmdir: invalid option -- '{}'\n", c));
                                return 1;
                            }
                        }
                    }
                }
                _ => {
                    io.err(&format!("rmdir: unrecognized option '{}'\n", a));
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
                        io.out(&format!("rmdir: removing directory, '{}'\n", d));
                    }
                }
                Err(e) => {
                    let non_empty = e.kind() == std::io::ErrorKind::DirectoryNotEmpty || e.raw_os_error() == Some(145);
                    if !(ignore_non_empty && non_empty) {
                        io.err(&format!("rmdir: failed to remove '{}': {}\n", d, io_err(&e)));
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

fn remove_tree(p: &Path, force: bool) -> std::io::Result<()> {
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
        clear_readonly(p);
        // read the whole directory first and close it before going down: holding one open
        // directory per level ran out of descriptors ("Too many open files") on deep trees
        let names: Vec<PathBuf> = fs::read_dir(p)?.map(|e| e.map(|e| e.path())).collect::<std::io::Result<_>>()?;
        for child in names {
            remove_tree(&child, force)?;
        }
        fs::remove_dir(p)
    } else {
        clear_readonly(p);
        fs::remove_file(p)
    }
}

pub fn rm(args: &[String], io: &Io, cwd: &Path) -> i32 {
    let (mut recursive, mut force, mut dir_ok, mut verbose) = (false, false, false, false);
    let mut no_preserve_root = false;
    let mut files = Vec::new();
    let mut done = false;
    for a in args {
        if !done && a == "--" {
            done = true;
        } else if !done && a.starts_with('-') && a.len() > 1 {
            match a.as_str() {
                "--recursive" => recursive = true,
                "--force" => force = true,
                "--dir" => dir_ok = true,
                "--verbose" => verbose = true,
                "--no-preserve-root" => no_preserve_root = true,
                "--preserve-root" => no_preserve_root = false,
                "--interactive" | "--one-file-system" => {}
                s if s.starts_with("--interactive=") => {}
                s if !s.starts_with("--") => {
                    for c in s[1..].chars() {
                        match c {
                            'r' | 'R' => recursive = true,
                            'f' => force = true,
                            'd' => dir_ok = true,
                            'v' => verbose = true,
                            'i' | 'I' => {}
                            _ => {
                                io.err(&format!("rm: invalid option -- '{}'\n", c));
                                return 1;
                            }
                        }
                    }
                }
                _ => {
                    io.err(&format!("rm: unrecognized option '{}'\n", a));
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
    let mut st = 0;
    for f in files {
        // GNU rm: never `.` or `..` (also `dir/.`, `../..`), and with -r never the root
        if is_dot_or_dotdot(&f) {
            io.err(&format!("rm: refusing to remove '.' or '..' directory: skipping '{}'\n", f));
            st = 1;
            continue;
        }
        let p = path::resolve(cwd, &f);
        if recursive && !no_preserve_root && is_root_dir(&p) {
            if f == "/" {
                io.err("rm: it is dangerous to operate recursively on '/'\n");
            } else {
                io.err(&format!("rm: it is dangerous to operate recursively on '{}' (same as '/')\n", f));
            }
            io.err("rm: use --no-preserve-root to override this failsafe\n");
            st = 1;
            continue;
        }
        let meta = match fs::symlink_metadata(&p) {
            Ok(m) => m,
            Err(e) if force && e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => {
                io.err(&format!("rm: cannot remove '{}': {}\n", f, io_err(&e)));
                st = 1;
                continue;
            }
        };
        let ft = meta.file_type();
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
                remove_tree(&p, force)
            } else if dir_ok {
                fs::remove_dir(&p)
            } else {
                io.err(&format!("rm: cannot remove '{}': Is a directory\n", f));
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
                    io.out(&format!("removed '{}'\n", f));
                }
            }
            Err(e) => {
                io.err(&format!("rm: cannot remove '{}': {}\n", f, io_err(&e)));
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
    preserve: bool,
    update: bool,
    verbose: bool,
    deref: bool,
}

fn join_disp(base: &str, name: &str) -> String {
    if base.ends_with('/') || base.ends_with('\\') {
        format!("{}{}", base, name)
    } else {
        format!("{}/{}", base, name)
    }
}

fn copy_one(src: &Path, dst: &Path, src_disp: &str, dst_disp: &str, opts: CpOpts, io: &Io) -> Result<(), String> {
    let smeta = if opts.deref {
        fs::metadata(src)
    } else {
        fs::symlink_metadata(src)
    }
    .map_err(|e| format!("cannot stat '{}': {}", src_disp, io_err(&e)))?;

    if smeta.file_type().is_symlink() && !opts.deref {
        if dst.exists() || fs::symlink_metadata(dst).is_ok() {
            if opts.no_clobber {
                return Ok(());
            }
            if opts.force {
                let _ = fs::remove_file(dst);
            }
        }
        let target = fs::read_link(src).map_err(|e| io_err(&e))?;
        make_symlink(&target, dst).map_err(|e| io_err(&e))?;
        if opts.verbose {
            io.out(&format!("'{}' -> '{}'\n", src_disp, dst_disp));
        }
        return Ok(());
    }

    if smeta.is_dir() {
        if !opts.recursive {
            return Err(format!("-r not specified; omitting directory '{}'", src_disp));
        }
        let created = !dst.exists();
        if created {
            fs::create_dir_all(dst).map_err(|e| format!("cannot create directory '{}': {}", dst_disp, io_err(&e)))?;
            if opts.verbose {
                io.out(&format!("'{}' -> '{}'\n", src_disp, dst_disp));
            }
        }
        // following symlinks (-L, and cp's default here): a link back to an ancestor would copy
        // for ever (GNU: "cannot copy cyclic symbolic link")
        let canon = fs::canonicalize(src).ok();
        if let Some(c) = &canon {
            if CP_ANCESTORS.with(|a| a.borrow().contains(c)) {
                return Err(format!("cannot copy cyclic symbolic link '{}'", src_disp));
            }
        }
        // read the whole directory and close it before going down (one open directory per
        // level ran out of descriptors on deep trees)
        let names: Vec<std::ffi::OsString> = fs::read_dir(src)
            .map_err(|e| io_err(&e))?
            .map(|e| e.map(|e| e.file_name()))
            .collect::<std::io::Result<_>>()
            .map_err(|e| io_err(&e))?;
        if let Some(c) = &canon {
            CP_ANCESTORS.with(|a| a.borrow_mut().push(c.clone()));
        }
        let mut r = Ok(());
        for fname in names {
            let fstr = fname.to_string_lossy();
            r = copy_one(&src.join(&fname), &dst.join(&fname), &join_disp(src_disp, &fstr), &join_disp(dst_disp, &fstr), opts, io);
            if r.is_err() {
                break;
            }
        }
        if canon.is_some() {
            CP_ANCESTORS.with(|a| a.borrow_mut().pop());
        }
        return r;
    }

    if dst.exists() {
        if opts.no_clobber {
            return Ok(());
        }
        if opts.update {
            if let (Ok(st), Ok(dt)) = (smeta.modified(), fs::metadata(dst).and_then(|m| m.modified())) {
                if st <= dt {
                    return Ok(());
                }
            }
        }
        if opts.force {
            clear_readonly(dst);
        }
    }
    if let Err(e) = fs::copy(src, dst) {
        if opts.force {
            let _ = fs::remove_file(dst);
            fs::copy(src, dst).map_err(|e2| format!("cannot create regular file '{}': {}", dst_disp, io_err(&e2)))?;
        } else {
            return Err(format!("cannot create regular file '{}': {}", dst_disp, io_err(&e)));
        }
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
        io.out(&format!("'{}' -> '{}'\n", src_disp, dst_disp));
    }
    Ok(())
}

pub fn cp(args: &[String], io: &Io, cwd: &Path) -> i32 {
    let mut opts = CpOpts {
        recursive: false, force: false, no_clobber: false, preserve: false,
        update: false, verbose: false, deref: true,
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
            else if a == "--archive" { opts.recursive = true; opts.preserve = true; opts.deref = false; }
            else if a == "--force" { opts.force = true; }
            else if a == "--no-clobber" { opts.no_clobber = true; }
            else if a == "--preserve" || a.starts_with("--preserve=") { opts.preserve = true; }
            else if a == "--update" || a.starts_with("--update=") { opts.update = true; }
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
                        b'a' => { opts.recursive = true; opts.preserve = true; opts.deref = false; }
                        b'd' | b'P' => { opts.deref = false; follow = false; }
                        b'L' | b'H' => { opts.deref = true; follow = true; }
                        b'f' => opts.force = true,
                        b'n' => opts.no_clobber = true,
                        b'p' => opts.preserve = true,
                        b'u' => opts.update = true,
                        b'v' => opts.verbose = true,
                        b'T' => no_target_dir = true,
                        b'i' => {}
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
                            io.err(&format!("cp: invalid option -- '{}'\n", c as char));
                            return 1;
                        }
                    }
                    k += 1;
                }
            } else {
                io.err(&format!("cp: unrecognized option '{}'\n", a));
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
        io.err(&format!("cp: target '{}' is not a directory\n", dst_str));
        return 1;
    }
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
        if opts.recursive && (if opts.deref { fs::metadata(&sp) } else { fs::symlink_metadata(&sp) }).map_or(false, |m| m.is_dir()) && is_inside(&dp, &sp) {
            io.err(&format!("cp: cannot copy a directory, '{}', into itself, '{}'\n", s, dst_disp));
            st = 1;
            continue;
        }
        if let Err(e) = copy_one(&sp, &dp, &s, &dst_disp, opts, io) {
            io.err(&format!("cp: {}\n", e));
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

pub fn mv(args: &[String], io: &Io, cwd: &Path) -> i32 {
    let (mut force, mut no_clobber, mut update, mut verbose, mut no_target_dir) = (false, false, false, false, false);
    let mut target_dir: Option<String> = None;
    let mut ops = Vec::new();
    let mut done = false;
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        if !done && a == "--" {
            done = true;
        } else if !done && a.starts_with('-') && a.len() > 1 {
            if a == "--force" { force = true; }
            else if a == "--no-clobber" { no_clobber = true; }
            else if a == "--update" || a.starts_with("--update=") { update = true; }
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
                        b'f' => force = true,
                        b'n' => no_clobber = true,
                        b'u' => update = true,
                        b'v' => verbose = true,
                        b'T' => no_target_dir = true,
                        b'i' => {}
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
                            io.err(&format!("mv: invalid option -- '{}'\n", c as char));
                            return 1;
                        }
                    }
                    k += 1;
                }
            } else {
                io.err(&format!("mv: unrecognized option '{}'\n", a));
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
        io.err(&format!("mv: target '{}' is not a directory\n", dst_str));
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
                io.err(&format!("mv: cannot stat '{}': {}\n", s, io_err(&e)));
                st = 1;
                continue;
            }
        };
        // GNU: a directory cannot go below itself. Without this check the rename failed and
        // the copy fallback copied the directory into itself until paths grew too long.
        if sp_meta.is_dir() && is_inside(&dp, &sp) {
            if fs::canonicalize(&dp).ok() != fs::canonicalize(&sp).ok() || !into_dir {
                io.err(&format!("mv: cannot move '{}' to a subdirectory of itself, '{}'\n", s, dst_disp));
                st = 1;
                continue;
            }
        }
        if let Ok(dp_meta) = fs::symlink_metadata(&dp) {
            if no_clobber {
                continue;
            }
            if update {
                if let (Ok(st_m), Ok(dt_m)) = (fs::metadata(&sp).and_then(|m| m.modified()), fs::metadata(&dp).and_then(|m| m.modified())) {
                    if st_m <= dt_m {
                        continue;
                    }
                }
            }
            let src_dir = sp_meta.is_dir();
            let dst_dir = dp_meta.is_dir();
            if src_dir && dst_dir {
                // R7: Never silently merge into an existing non-empty directory!
                let is_empty = fs::read_dir(&dp).map(|mut rd| rd.next().is_none()).unwrap_or(false);
                if !is_empty {
                    io.err(&format!("mv: cannot overwrite '{}': Directory not empty\n", dst_disp));
                    st = 1;
                    continue;
                }
                if let Err(e) = fs::remove_dir(&dp) {
                    io.err(&format!("mv: cannot overwrite '{}': {}\n", dst_disp, io_err(&e)));
                    st = 1;
                    continue;
                }
            } else if src_dir && !dst_dir {
                io.err(&format!("mv: cannot overwrite non-directory '{}' with directory '{}'\n", dst_disp, s));
                st = 1;
                continue;
            } else if !src_dir && dst_dir {
                io.err(&format!("mv: cannot overwrite directory '{}' with non-directory\n", dst_disp));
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
                let cp_opts = CpOpts { recursive: true, force: true, no_clobber: false, preserve: true, update: false, verbose: false, deref: false };
                if copy_one(&sp, &dp, &s, &dst_disp, cp_opts, io).is_ok() {
                    let _ = remove_tree(&sp, true);
                    return Ok(());
                }
            }
            Err(e)
        });
        match r {
            Ok(()) => {
                if verbose {
                    io.out(&format!("renamed '{}' -> '{}'\n", s, dst_disp));
                }
            }
            Err(e) => {
                io.err(&format!("mv: cannot move '{}' to '{}': {}\n", s, dst_disp, io_err(&e)));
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
                        Ok((secs, ns)) => {
                            ts = Some(if secs >= 0 {
                                UNIX_EPOCH + Duration::new(secs as u64, ns)
                            } else {
                                UNIX_EPOCH.checked_sub(Duration::from_secs((-secs) as u64)).unwrap_or(UNIX_EPOCH)
                            });
                        }
                        Err(e) => {
                            io.err(&format!("touch: {}\n", e));
                            return 1;
                        }
                    }
                }
            } else if let Some(sp) = a.strip_prefix("--date=").or_else(|| a.strip_prefix("-d")) {
                match sys_ops::parse_date_string(sp, 0) {
                    Ok((secs, ns)) => {
                        ts = Some(if secs >= 0 {
                            UNIX_EPOCH + Duration::new(secs as u64, ns)
                        } else {
                            UNIX_EPOCH.checked_sub(Duration::from_secs((-secs) as u64)).unwrap_or(UNIX_EPOCH)
                        });
                    }
                    Err(e) => {
                        io.err(&format!("touch: {}\n", e));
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
                            io.err(&format!("touch: failed to get attributes of '{}': {}\n", rf, io_err(&e)));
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
                            io.err(&format!("touch: invalid date format '{}'\n", sp));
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
                        'f' | 'h' => {}
                        _ => {
                            io.err(&format!("touch: invalid option -- '{}'\n", c));
                            return 1;
                        }
                    }
                }
            } else {
                io.err(&format!("touch: unrecognized option '{}'\n", a));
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
            if let Err(e) = OpenOptions::new().create(true).write(true).open(&p) {
                io.err(&format!("touch: cannot touch '{}': {}\n", f, io_err(&e)));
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

pub fn ln(args: &[String], io: &Io, cwd: &Path) -> i32 {
    let (mut sym, mut force, mut verbose, mut no_target_dir) = (false, false, false, false);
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
            else if a == "--force" { force = true; }
            else if a == "--verbose" { verbose = true; }
            else if a == "--no-target-directory" { no_target_dir = true; }
            else if a == "--no-dereference" || a == "--relative" {}
            else if a == "--target-directory" { i += 1; target_dir = args.get(i).cloned(); }
            else if let Some(d) = a.strip_prefix("--target-directory=") { target_dir = Some(d.to_string()); }
            else if !a.starts_with("--") {
                for c in a[1..].chars() {
                    match c {
                        's' => sym = true,
                        'f' => force = true,
                        'v' => verbose = true,
                        'T' => no_target_dir = true,
                        'n' | 'r' | 'i' => {}
                        _ => {
                            io.err(&format!("ln: invalid option -- '{}'\n", c));
                            return 1;
                        }
                    }
                }
            } else {
                io.err(&format!("ln: unrecognized option '{}'\n", a));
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
    let (targets, link_base, into_dir) = if let Some(td) = target_dir {
        (ops, path::resolve(cwd, &td), true)
    } else if ops.len() == 1 {
        let t = ops.pop().unwrap();
        let name = Path::new(&t).file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| t.clone());
        (vec![t], cwd.join(name), false)
    } else {
        let dst = ops.pop().unwrap();
        let dp = path::resolve(cwd, &dst);
        let into = !no_target_dir && (ops.len() > 1 || dp.is_dir());
        (ops, dp, into)
    };
    let mut st = 0;
    for t in targets {
        let lp = if into_dir {
            let name = Path::new(&t).file_name().unwrap_or_else(|| std::ffi::OsStr::new(&t));
            link_base.join(name)
        } else {
            link_base.clone()
        };
        if force && (lp.exists() || fs::symlink_metadata(&lp).is_ok()) {
            let _ = fs::remove_file(&lp).or_else(|_| fs::remove_dir(&lp));
        }
        let res = if sym {
            // For symlinks, store native path on Windows if it's a POSIX drive path, else preserve relative form
            let targ_str = if t.starts_with("/tmp") || (t.len() >= 2 && t.starts_with('/') && t.as_bytes()[1].is_ascii_alphabetic() && (t.len() == 2 || t.as_bytes()[2] == b'/')) {
                path::to_native(&t)
            } else {
                t.clone()
            };
            make_symlink(Path::new(&targ_str), &lp)
        } else {
            let tp = path::resolve(cwd, &t);
            fs::hard_link(&tp, &lp)
        };
        match res {
            Ok(()) => {
                if verbose {
                    io.out(&format!("'{}' -> '{}'\n", lp.display(), t));
                }
            }
            Err(e) => {
                io.err(&format!("ln: failed to create link '{}': {}\n", lp.display(), io_err(&e)));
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
    recursive: bool,
    reverse: bool,
    sort_time: bool,
    sort_size: bool,
    no_sort: bool,
    human: bool,
    dir_only: bool,
    classify: bool,
    slash_dir: bool,
    group_dirs_first: bool,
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

fn fmt_ls_entry(name: &str, p: &Path, opts: LsOpts) -> String {
    let meta = fs::symlink_metadata(p).ok();
    let suffix = if opts.classify {
        match meta.as_ref().map(|m| m.file_type()) {
            Some(ft) if ft.is_symlink() => "@",
            Some(ft) if ft.is_dir() => "/",
            _ => "",
        }
    } else if opts.slash_dir {
        if meta.as_ref().map(|m| m.is_dir()).unwrap_or(false) { "/" } else { "" }
    } else {
        ""
    };
    if !opts.long {
        return format!("{}{}", name, suffix);
    }
    let (ftype, perms, nlink, sz, mtime) = match meta {
        Some(m) => {
            let ft = m.file_type();
            let tc = if ft.is_symlink() { 'l' } else if ft.is_dir() { 'd' } else { '-' };
            #[cfg(unix)]
            let (ps, nl) = {
                use std::os::unix::fs::{MetadataExt, PermissionsExt};
                (format_unix_perms(m.permissions().mode()), m.nlink())
            };
            #[cfg(not(unix))]
            let (ps, nl) = {
                let ro = m.permissions().readonly();
                let s = if ft.is_dir() {
                    if ro { "r-xr-xr-x" } else { "rwxr-xr-x" }
                } else if ro {
                    "r--r--r--"
                } else {
                    "rw-r--r--"
                };
                (s.to_string(), 1u64)
            };
            let mt = m.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_secs() as i64).unwrap_or(0);
            (tc, ps, nl, m.len(), mt)
        }
        None => ('?', "?????????".to_string(), 1u64, 0, 0),
    };
    let days = mtime.div_euclid(86400);
    let rem = mtime.rem_euclid(86400);
    let (_, mo, d) = sys_ops::civil_from_days(days);
    let h = rem / 3600;
    let mi = (rem % 3600) / 60;
    const MON: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    let size_s = if opts.human { format!("{:>5}", human_size(sz)) } else { format!("{:>8}", sz) };
    let link_tail = if ftype == 'l' {
        fs::read_link(p).map(|t| format!(" -> {}", t.to_string_lossy())).unwrap_or_default()
    } else {
        String::new()
    };
    format!("{}{} {} user user {} {} {:2} {:02}:{:02} {}{}{}", ftype, perms, nlink, size_s, MON[(mo - 1) as usize], d, h, mi, name, suffix, link_tail)
}

fn sort_ls_entries(entries: &mut [(String, PathBuf, bool, u64, SystemTime)], opts: LsOpts) {
    if opts.no_sort {
        return;
    }
    entries.sort_by(|a, b| {
        let ord = if opts.group_dirs_first && a.2 != b.2 {
            b.2.cmp(&a.2)
        } else if opts.sort_time {
            b.4.cmp(&a.4).then_with(|| a.0.cmp(&b.0))
        } else if opts.sort_size {
            b.3.cmp(&a.3).then_with(|| a.0.cmp(&b.0))
        } else {
            a.0.cmp(&b.0)
        };
        if opts.reverse { ord.reverse() } else { ord }
    });
}

fn list_dir(disp: &str, p: &Path, opts: LsOpts, show_hdr: bool, first: &mut bool, out: &mut String, io: &Io) -> i32 {
    let rd = match fs::read_dir(p) {
        Ok(r) => r,
        Err(e) => {
            io.err(&format!("ls: cannot open directory '{}': {}\n", disp, io_err(&e)));
            return 2;
        }
    };
    let mut entries: Vec<(String, PathBuf, bool, u64, SystemTime)> = Vec::new();
    if opts.all {
        let m = fs::metadata(p).ok();
        let mt = m.as_ref().and_then(|x| x.modified().ok()).unwrap_or(UNIX_EPOCH);
        entries.push((".".into(), p.to_path_buf(), true, 0, mt));
        entries.push(("..".into(), p.join(".."), true, 0, mt));
    }
    for ent in rd.flatten() {
        let name = ent.file_name().to_string_lossy().to_string();
        if !opts.all && !opts.almost_all && name.starts_with('.') {
            continue;
        }
        let ep = ent.path();
        let m = fs::symlink_metadata(&ep).ok();
        let is_dir = m.as_ref().map(|x| x.is_dir()).unwrap_or(false);
        let sz = m.as_ref().map(|x| x.len()).unwrap_or(0);
        let mt = m.as_ref().and_then(|x| x.modified().ok()).unwrap_or(UNIX_EPOCH);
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
        let total_blocks: u64 = entries.iter().map(|e| (e.3 + 1023) / 1024).sum();
        out.push_str(&format!("total {}\n", total_blocks));
    }
    for (name, ep, _, _, _) in &entries {
        out.push_str(&fmt_ls_entry(name, ep, opts));
        out.push('\n');
    }
    let mut st = 0;
    if opts.recursive {
        for (name, ep, is_dir, _, _) in &entries {
            if *is_dir && name != "." && name != ".." {
                let sub_disp = if disp.ends_with('/') { format!("{}{}", disp, name) } else { format!("{}/{}", disp, name) };
                let r = list_dir(&sub_disp, ep, opts, true, first, out, io);
                if r != 0 { st = r; }
            }
        }
    }
    st
}

pub fn ls(args: &[String], io: &Io, cwd: &Path) -> i32 {
    let mut opts = LsOpts {
        all: false, almost_all: false, long: false, recursive: false, reverse: false,
        sort_time: false, sort_size: false, no_sort: false, human: false, dir_only: false,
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
                "--group-directories-first" => opts.group_dirs_first = true,
                s if s.starts_with("--color") || s.starts_with("--time-style") || s.starts_with("--quoting-style") || s == "--full-time" => {
                    if s == "--full-time" { opts.long = true; }
                }
                s if !s.starts_with("--") => {
                    for c in s[1..].chars() {
                        match c {
                            'a' => opts.all = true,
                            'A' => opts.almost_all = true,
                            'l' | 'g' | 'o' | 'n' => opts.long = true,
                            '1' | 'C' | 'x' | 'm' | 'q' | 'b' | 'i' | 's' | 'L' | 'H' | 'v' | 'X' | 'c' | 'u' | 'k' | 'G' => {}
                            'R' => opts.recursive = true,
                            'r' => opts.reverse = true,
                            't' => opts.sort_time = true,
                            'S' => opts.sort_size = true,
                            'U' | 'f' => { opts.no_sort = true; if c == 'f' { opts.all = true; } }
                            'h' => opts.human = true,
                            'd' => opts.dir_only = true,
                            'F' => opts.classify = true,
                            'p' => opts.slash_dir = true,
                            _ => {
                                io.err(&format!("ls: invalid option -- '{}'\n", c));
                                return 2;
                            }
                        }
                    }
                }
                _ => {
                    io.err(&format!("ls: unrecognized option '{}'\n", a));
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
    let multi = targets.len() > 1;
    let mut out = String::new();
    let mut st = 0;
    let mut files: Vec<(String, PathBuf, bool, u64, SystemTime)> = Vec::new();
    let mut dirs: Vec<(String, PathBuf, bool, u64, SystemTime)> = Vec::new();
    for t in &targets {
        let p = path::resolve(cwd, t);
        match fs::symlink_metadata(&p) {
            Err(e) => {
                io.err(&format!("ls: cannot access '{}': {}\n", t, io_err(&e)));
                st = 2;
            }
            Ok(m) => {
                let is_dir = if m.file_type().is_symlink() {
                    !opts.long && fs::metadata(&p).map(|x| x.is_dir()).unwrap_or(false)
                } else {
                    m.is_dir()
                };
                let sz = m.len();
                let mt = m.modified().ok().unwrap_or(UNIX_EPOCH);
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
    for (name, p, _, _, _) in &files {
        out.push_str(&fmt_ls_entry(name, p, opts));
        out.push('\n');
        first = false;
    }
    for (disp, p, _, _, _) in &dirs {
        let r = list_dir(disp, p, opts, multi || !files.is_empty(), &mut first, &mut out, io);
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

pub fn realpath(args: &[String], io: &Io, cwd: &Path) -> i32 {
    let (mut must_exist, mut no_symlinks, mut quiet, mut zero) = (false, false, false, false);
    let mut rel_to: Option<String> = None;
    let mut paths = Vec::new();
    let mut done = false;
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        if !done && a == "--" { done = true; }
        else if !done && a.starts_with('-') && a.len() > 1 {
            if a == "-e" || a == "--canonicalize-existing" { must_exist = true; }
            else if a == "-m" || a == "--canonicalize-missing" { must_exist = false; }
            else if a == "-s" || a == "--no-symlinks" || a == "--strip" { no_symlinks = true; }
            else if a == "-q" || a == "--quiet" { quiet = true; }
            else if a == "-z" || a == "--zero" { zero = true; }
            else if let Some(v) = a.strip_prefix("--relative-to=") { rel_to = Some(v.to_string()); }
            else if a == "--relative-to" { i += 1; rel_to = args.get(i).cloned(); }
            else if a.starts_with("--relative-base") || a == "-L" || a == "-P" {}
            else if !a.starts_with("--") {
                for c in a[1..].chars() {
                    match c {
                        'e' => must_exist = true,
                        'm' => must_exist = false,
                        's' => no_symlinks = true,
                        'q' => quiet = true,
                        'z' => zero = true,
                        'L' | 'P' => {}
                        _ => {
                            io.err(&format!("realpath: invalid option -- '{}'\n", c));
                            return 1;
                        }
                    }
                }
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
        let abs = path::resolve(cwd, s);
        if no_symlinks {
            return Ok(lexical_abs(&abs));
        }
        match fs::canonicalize(&abs) {
            Ok(c) => {
                // strip \\?\ prefix on Windows
                let cs = c.to_string_lossy();
                Ok(PathBuf::from(cs.strip_prefix(r"\\?\").unwrap_or(&cs)))
            }
            Err(_e) if !must_exist => {
                // Canonicalize deepest existing ancestor + join tail
                let mut cur = lexical_abs(&abs);
                let mut tail = Vec::new();
                while let Some(name) = cur.file_name().map(|x| x.to_os_string()) {
                    if let Ok(c) = fs::canonicalize(&cur) {
                        let cs = c.to_string_lossy();
                        let mut base = PathBuf::from(cs.strip_prefix(r"\\?\").unwrap_or(&cs));
                        for t in tail.into_iter().rev() {
                            base.push(t);
                        }
                        return Ok(base);
                    }
                    tail.push(name);
                    if !cur.pop() {
                        break;
                    }
                }
                Ok(lexical_abs(&abs))
            }
            Err(e) => Err(e),
        }
    };
    let rel_base = match rel_to {
        Some(ref r) => resolve_one(r).ok(),
        None => None,
    };
    let mut out = String::new();
    let mut st = 0;
    for p in paths {
        match resolve_one(&p) {
            Ok(res) => {
                let s = if let Some(ref base) = rel_base {
                    if let Some(rp) = rel_path(base, &res) {
                        rp.to_string_lossy().replace('\\', "/")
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
                    io.err(&format!("realpath: {}: {}\n", p, io_err(&e)));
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

pub fn mktemp(args: &[String], io: &Io, cwd: &Path) -> i32 {
    let (mut is_dir, mut dry_run, mut quiet) = (false, false, false);
    let mut tmpdir: Option<String> = None;
    let mut suffix = String::new();
    let mut tmpl: Option<String> = None;
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        if a == "-d" || a == "--directory" { is_dir = true; }
        else if a == "-u" || a == "--dry-run" { dry_run = true; }
        else if a == "-q" || a == "--quiet" { quiet = true; }
        else if a == "-t" { if tmpdir.is_none() { tmpdir = Some(String::new()); } }
        else if a == "-p" || a == "--tmpdir" {
            if i + 1 < args.len() && !args[i + 1].starts_with('-') {
                i += 1;
                tmpdir = Some(args[i].clone());
            } else {
                tmpdir = Some(String::new());
            }
        } else if let Some(v) = a.strip_prefix("--tmpdir=") {
            tmpdir = Some(v.to_string());
        } else if let Some(v) = a.strip_prefix("--suffix=") {
            suffix = v.to_string();
        } else if a == "--suffix" {
            i += 1;
            if let Some(v) = args.get(i) { suffix = v.clone(); }
        } else if !a.starts_with('-') {
            tmpl = Some(a.to_string());
        } else if !a.starts_with("--") {
            for c in a[1..].chars() {
                match c {
                    'd' => is_dir = true,
                    'u' => dry_run = true,
                    'q' => quiet = true,
                    't' => if tmpdir.is_none() { tmpdir = Some(String::new()); },
                    _ => {}
                }
            }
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
            io.err(&format!("mktemp: too few X's in template '{}'\n", template));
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
                io.out(&format!("{}\n", disp_out()));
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
                io.out(&format!("{}\n", disp_out()));
                return 0;
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => {
                if !quiet {
                    io.err(&format!("mktemp: failed to create via template '{}': {}\n", template, io_err(&e)));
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

fn du_walk(
    disp: &str,
    p: &Path,
    depth: usize,
    max_depth: Option<usize>,
    all: bool,
    apparent: bool,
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
        io.err(&format!("du: maximum directory nesting exceeded at '{}'\n", disp));
        *st = 1;
        return 0;
    }
    let meta = if deref { fs::metadata(p) } else { fs::symlink_metadata(p) };
    let meta = match meta {
        Ok(m) => m,
        Err(e) => {
            io.err(&format!("du: cannot access '{}': {}\n", disp, io_err(&e)));
            *st = 1;
            return 0;
        }
    };
    let own_bytes = if meta.is_dir() {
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
    let mut total = own_bytes;
    let is_dir = meta.is_dir() && (!meta.file_type().is_symlink() || deref);
    if is_dir {
        let canon = if deref { fs::canonicalize(p).ok() } else { None };
        if let Some(ref c) = canon {
            if ancestors.contains(c) {
                io.err(&format!("du: warning: circular directory structure at '{}'\n", disp));
                *st = 1;
                return 0;
            }
            ancestors.push(c.clone());
        }
        match fs::read_dir(p) {
            Ok(rd) => {
                let mut ents: Vec<_> = rd.flatten().collect();
                ents.sort_by_key(|e| e.file_name());
                for ent in ents {
                    let name = ent.file_name().to_string_lossy().to_string();
                    let child_disp = if disp.ends_with('/') { format!("{}{}", disp, name) } else { format!("{}/{}", disp, name) };
                    total += du_walk(&child_disp, &ent.path(), depth + 1, max_depth, all, apparent, deref, block_size, human, sep, ancestors, out, io, st);
                }
            }
            Err(e) => {
                io.err(&format!("du: cannot read directory '{}': {}\n", disp, io_err(&e)));
                *st = 1;
            }
        }
        if canon.is_some() {
            ancestors.pop();
        }
    }
    let show = (is_dir || all || depth == 0) && max_depth.map_or(true, |md| depth <= md);
    if show {
        let val = if human {
            human_size(total)
        } else {
            let units = if total == 0 { 0 } else { (total + block_size - 1) / block_size };
            format!("{}", units)
        };
        out.push_str(&format!("{}\t{}{}", val, disp, sep));
    }
    total
}

pub fn du(args: &[String], io: &Io, cwd: &Path) -> i32 {
    let (mut all, mut apparent, mut human, mut total_flag, mut deref, mut zero) = (false, false, false, false, false, false);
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
            else if a == "--human-readable" { human = true; }
            else if a == "--total" { total_flag = true; }
            else if a == "--dereference" { deref = true; }
            else if a == "--null" { zero = true; }
            else if a == "--bytes" { apparent = true; block_size = 1; }
            else if let Some(v) = a.strip_prefix("--max-depth=") { max_depth = v.parse().ok(); }
            else if a == "--max-depth" { i += 1; max_depth = args.get(i).and_then(|v| v.parse().ok()); }
            else if let Some(v) = a.strip_prefix("--block-size=") {
                if let Some(bs) = parse_block_size(v) { block_size = bs; }
            } else if a == "--block-size" {
                i += 1;
                if let Some(bs) = args.get(i).and_then(|v| parse_block_size(v)) { block_size = bs; }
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
                            max_depth = v.parse().ok();
                            break;
                        }
                        b'B' => {
                            let v = if k + 1 < bs.len() { &a[k + 1..] } else { i += 1; args.get(i).map(|s| s.as_str()).unwrap_or("") };
                            if let Some(b) = parse_block_size(v) { block_size = b; }
                            break;
                        }
                        c => {
                            io.err(&format!("du: invalid option -- '{}'\n", c as char));
                            return 1;
                        }
                    }
                    k += 1;
                }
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
        grand += du_walk(&p, &rp, 0, max_depth, all, apparent, deref, block_size, human, sep, &mut ancestors, &mut out, io, &mut st);
    }
    if total_flag {
        let val = if human { human_size(grand) } else { format!("{}", (grand + block_size - 1) / block_size) };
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
