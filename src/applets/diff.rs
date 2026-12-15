//! A self-written `diff` (r4): normal and unified (`-u`, `-U N`) output, `-q`, `--label`,
//! `-r` for directories, `-` for stdin, "\ No newline at end of file". Line diff with Myers'
//! O(ND) algorithm. Exit status like GNU diff: 0 same, 1 different, 2 trouble.
use crate::shell::Io;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

#[inline(never)]
fn join_slash(a: &str, b: &str) -> String {
    let t = a.trim_end_matches('/');
    let mut s = String::with_capacity(t.len() + b.len() + 1);
    s.push_str(t);
    s.push('/');
    s.push_str(b);
    s
}

struct Opts {
    unified: Option<usize>,
    brief: bool,
    recursive: bool,
    new_file: bool,
    text: bool,
    strip_trailing_cr: bool,
    labels: Vec<String>,
    ignore_ws_amount: bool,
    ignore_all_ws: bool,
    ignore_case: bool,
    ignore_blank: bool,
}

#[inline(never)]
pub fn run(args: Vec<String>, io: &Io, cwd: PathBuf) -> i32 {
    let mut o = Opts {
        unified: None,
        brief: false,
        recursive: false,
        new_file: false,
        text: false,
        strip_trailing_cr: false,
        labels: vec![],
        ignore_ws_amount: false,
        ignore_all_ws: false,
        ignore_case: false,
        ignore_blank: false,
    };
    let mut files = vec![];
    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        if a == "--" {
            files.extend(args[i + 1..].iter().cloned());
            break;
        }
        if let Some(l) = a.strip_prefix("--label=") {
            o.labels.push(l.to_string());
        } else if a == "--label" || a == "-L" {
            i += 1;
            let Some(v) = args.get(i) else {
                crate::applets::err_opt_arg(io, "diff", a);
                return 2;
            };
            o.labels.push(v.clone());
        } else if a == "-u" || a == "--unified" {
            o.unified = Some(3);
        } else if let Some(n) = a.strip_prefix("--unified=") {
            match n.parse::<usize>() {
                Ok(v) => o.unified = Some(v),
                Err(_) => {
                    io.errf(format_args!("diff: invalid context length '{}'\n", n));
                    return 2;
                }
            }
        } else if a == "-U" {
            i += 1;
            match args.get(i).map(|s| s.as_str()) {
                Some(n) => match n.parse::<usize>() {
                    Ok(v) => o.unified = Some(v),
                    Err(_) => {
                        io.errf(format_args!("diff: invalid context length '{}'\n", n));
                        return 2;
                    }
                },
                None => {
                    io.err("diff: option requires an argument -- 'U'\n");
                    return 2;
                }
            }
        } else if a.starts_with("-U") && a.len() > 2 {
            let n = &a[2..];
            match n.parse::<usize>() {
                Ok(v) => o.unified = Some(v),
                Err(_) => {
                    io.errf(format_args!("diff: invalid context length '{}'\n", n));
                    return 2;
                }
            }
        } else if a == "-q" || a == "--brief" {
            o.brief = true;
        } else if a == "-r" || a == "--recursive" {
            o.recursive = true;
        } else if a == "-N" || a == "--new-file" {
            o.new_file = true;
        } else if a == "-a" || a == "--text" {
            o.text = true;
        } else if a == "--strip-trailing-cr" {
            o.strip_trailing_cr = true;
        } else if a == "-b" || a == "--ignore-space-change" {
            o.ignore_ws_amount = true;
        } else if a == "-w" || a == "--ignore-all-space" {
            o.ignore_all_ws = true;
        } else if a == "-i" || a == "--ignore-case" {
            o.ignore_case = true;
        } else if a == "-B" || a == "--ignore-blank-lines" {
            o.ignore_blank = true;
        } else if a.starts_with('-') && a.len() > 1 && !a.starts_with("--") && a.chars().skip(1).all(|c| "uqrNawbiB".contains(c)) {
            for c in a.chars().skip(1) {
                match c {
                    'u' => o.unified = Some(3),
                    'q' => o.brief = true,
                    'r' => o.recursive = true,
                    'N' => o.new_file = true,
                    'a' => o.text = true,
                    'w' => o.ignore_all_ws = true,
                    'b' => o.ignore_ws_amount = true,
                    'i' => o.ignore_case = true,
                    'B' => o.ignore_blank = true,
                    _ => {}
                }
            }
        } else if a.starts_with('-') && a != "-" {
            crate::applets::err_unrec_opt(io, "diff", a);
            return 2;
        } else {
            files.push(a.clone());
        }
        i += 1;
    }
    if files.len() != 2 {
        io.err(if files.len() < 2 { "diff: missing operand\n" } else { "diff: extra operand\n" });
        return 2;
    }
    let mut out: Vec<u8> = Vec::new();
    let st = diff_paths(&files[0], &files[1], &o, io, &cwd, &mut out, true);
    if !out.is_empty() {
        if let Some(mut f) = io.fds[1].as_deref() {
            let _ = f.write_all(&out);
            let _ = f.flush();
        }
    }
    st
}

fn diff_paths(a: &str, b: &str, o: &Opts, io: &Io, cwd: &Path, out: &mut Vec<u8>, top: bool) -> i32 {
    let pa = crate::path::resolve(cwd, a);
    let pb = crate::path::resolve(cwd, b);
    let (da, db) = (a != "-" && pa.is_dir(), b != "-" && pb.is_dir());
    if da && db {
        return diff_dirs(a, b, &pa, &pb, o, io, cwd, out);
    }
    // `diff file dir` compares with dir/file
    let (a, b) = if da && !db {
        let base = Path::new(b).file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
        (join_slash(a, &base), b.to_string())
    } else if db && !da {
        let base = Path::new(a).file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
        (a.to_string(), join_slash(b, &base))
    } else {
        (a.to_string(), b.to_string())
    };
    let (ta, a_missing) = match read_input(&a, io, cwd) {
        Ok(t) => (t, false),
        Err((true, _)) if o.new_file => (Vec::new(), true),
        Err((_, e)) => {
            io.errf(format_args!("diff: {}: {}\n", a, e));
            return 2;
        }
    };
    let (tb, b_missing) = match read_input(&b, io, cwd) {
        Ok(t) => (t, false),
        Err((true, _)) if o.new_file && !a_missing => (Vec::new(), true),
        Err((_, e)) => {
            if a_missing {
                io.errf(format_args!("diff: {}: No such file or directory\n", a));
            }
            io.errf(format_args!("diff: {}: {}\n", b, e));
            return 2;
        }
    };
    if ta == tb {
        return 0;
    }
    let is_bin = !o.text && (ta[..ta.len().min(8192)].contains(&0) || tb[..tb.len().min(8192)].contains(&0));
    if is_bin {
        let _ = writeln!(out, "Binary files {} and {} differ", a, b);
        return 1;
    }
    let la = split_lines(&ta, o.strip_trailing_cr);
    let lb = split_lines(&tb, o.strip_trailing_cr);
    let ka: Vec<(Vec<u8>, bool)> = la.iter().map(|l| key(l, o)).collect();
    let kb: Vec<(Vec<u8>, bool)> = lb.iter().map(|l| key(l, o)).collect();
    let script = myers(&ka, &kb);
    let ignored = compute_ignored_blank(&script, &la, &lb, o.ignore_blank, o.ignore_all_ws || o.ignore_ws_amount);
    if !script.iter().enumerate().any(|(idx, e)| !matches!(e, Edit::Eq(..)) && !ignored[idx]) {
        return 0;
    }
    if o.brief {
        let _ = writeln!(out, "Files {} and {} differ", a, b);
        return 1;
    }
    if !top {
        let _ = writeln!(
            out,
            "diff -r{}{} {} {}",
            if o.unified.is_some() { "u" } else { "" },
            if o.new_file { "N" } else { "" },
            a,
            b
        );
    }
    if let Some(ctx) = o.unified {
        write_u_header(out, b"--- ", o.labels.first().map(|s| s.as_str()), &a, a_missing, cwd);
        write_u_header(out, b"+++ ", o.labels.get(1).map(|s| s.as_str()), &b, b_missing, cwd);
        unified(&script, &ignored, &la, &lb, ctx, out);
    } else {
        normal(&script, &ignored, &la, &lb, out);
    }
    1
}

#[inline(never)]
fn diff_dir_one_side(a: &str, b: &str, dir_path: &Path, o: &Opts, io: &Io, cwd: &Path, out: &mut Vec<u8>) -> i32 {
    let mut entries: Vec<String> = std::fs::read_dir(dir_path)
        .map(|r| r.filter_map(|e| e.ok()).map(|e| e.file_name().to_string_lossy().into_owned()).collect())
        .unwrap_or_default();
    crate::applets::sort_strs(&mut entries);
    let mut st = 0;
    for n in entries {
        let sa = join_slash(a, &n);
        let sb = join_slash(b, &n);
        let sub = dir_path.join(&n);
        if sub.is_dir() {
            if o.recursive {
                st = st.max(diff_dir_one_side(&sa, &sb, &sub, o, io, cwd, out));
            }
        } else {
            st = st.max(diff_paths(&sa, &sb, o, io, cwd, out, false));
        }
    }
    st
}

#[inline(never)]
fn diff_dirs(a: &str, b: &str, pa: &Path, pb: &Path, o: &Opts, io: &Io, cwd: &Path, out: &mut Vec<u8>) -> i32 {
    let names = |p: &Path| -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(p).map(|r| r.filter_map(|e| e.ok()).map(|e| e.file_name().to_string_lossy().into_owned()).collect()).unwrap_or_default();
        crate::applets::sort_strs(&mut v);
        v
    };
    let na = names(pa);
    let nb = names(pb);
    let mut all: Vec<String> = na.iter().chain(nb.iter()).cloned().collect();
    crate::applets::sort_strs(&mut all);
    all.dedup();
    let mut st = 0;
    for n in all {
        let ia = na.contains(&n);
        let ib = nb.contains(&n);
        let sa = join_slash(a, &n);
        let sb = join_slash(b, &n);
        if ia && !ib {
            if o.new_file {
                let sub = pa.join(&n);
                if sub.is_dir() {
                    if o.recursive {
                        st = st.max(diff_dir_one_side(&sa, &sb, &sub, o, io, cwd, out));
                    } else {
                        let _ = writeln!(out, "Only in {}: {}", a.trim_end_matches('/'), n);
                        st = st.max(1);
                    }
                } else {
                    st = st.max(diff_paths(&sa, &sb, o, io, cwd, out, false));
                }
            } else {
                let _ = writeln!(out, "Only in {}: {}", a.trim_end_matches('/'), n);
                st = st.max(1);
            }
            continue;
        }
        if ib && !ia {
            if o.new_file {
                let sub = pb.join(&n);
                if sub.is_dir() {
                    if o.recursive {
                        st = st.max(diff_dir_one_side(&sa, &sb, &sub, o, io, cwd, out));
                    } else {
                        let _ = writeln!(out, "Only in {}: {}", b.trim_end_matches('/'), n);
                        st = st.max(1);
                    }
                } else {
                    st = st.max(diff_paths(&sa, &sb, o, io, cwd, out, false));
                }
            } else {
                let _ = writeln!(out, "Only in {}: {}", b.trim_end_matches('/'), n);
                st = st.max(1);
            }
            continue;
        }
        let (xa, xb) = (pa.join(&n).is_dir(), pb.join(&n).is_dir());
        if xa && xb {
            if o.recursive {
                st = st.max(diff_dirs(&sa, &sb, &pa.join(&n), &pb.join(&n), o, io, cwd, out));
            } else {
                let _ = writeln!(out, "Common subdirectories: {} and {}", sa, sb);
            }
        } else if xa != xb {
            let _ = writeln!(out, "File {} is a {} while file {} is a {}", sa, if xa { "directory" } else { "regular file" }, sb, if xb { "directory" } else { "regular file" });
            st = st.max(1);
        } else {
            st = st.max(diff_paths(&sa, &sb, o, io, cwd, out, false));
        }
    }
    st
}

#[inline(never)]
fn write_u_header(out: &mut Vec<u8>, pfx: &[u8], label: Option<&str>, p: &str, missing: bool, cwd: &Path) {
    out.extend_from_slice(pfx);
    if let Some(lbl) = label {
        out.extend_from_slice(lbl.as_bytes());
        out.push(b'\n');
        return;
    }
    if missing {
        let _ = writeln!(out, "{}\t1970-01-01 00:00:00.000000000 +0000", p);
        return;
    }
    let t = if p == "-" {
        std::time::SystemTime::now()
    } else {
        std::fs::metadata(crate::path::resolve(cwd, p)).and_then(|m| m.modified()).unwrap_or_else(|_| std::time::SystemTime::now())
    };
    let d = t.duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    let secs = d.as_secs() as i64;
    let (y, mo, da) = crate::applets::sys_ops::civil_from_days(secs.div_euclid(86400));
    let r = secs.rem_euclid(86400);
    let _ = writeln!(out, "{}\t{:04}-{:02}-{:02} {:02}:{:02}:{:02}.{:09} +0000", p, y, mo, da, r / 3600, r % 3600 / 60, r % 60, d.subsec_nanos());
}

fn read_input(p: &str, io: &Io, cwd: &Path) -> Result<Vec<u8>, (bool, String)> {
    if p == "-" {
        let mut v = vec![];
        if let Some(f) = io.fds[0].as_deref() {
            let mut f = f;
            let _ = f.read_to_end(&mut v);
        }
        return Ok(v);
    }
    std::fs::read(crate::path::resolve(cwd, p))
        .map_err(|e| (e.kind() == std::io::ErrorKind::NotFound, crate::shell::io_err_text(&e)))
}

/// Raw byte lines without their "\n"; the last element records whether the file ended without newline.
struct Line {
    text: Vec<u8>,
    no_nl: bool,
}

fn split_lines(b: &[u8], strip_cr: bool) -> Vec<Line> {
    let mut v: Vec<Line> = vec![];
    if b.is_empty() {
        return v;
    }
    let mut parts: Vec<&[u8]> = b.split(|&x| x == b'\n').collect();
    let ends_nl = b.ends_with(b"\n");
    if ends_nl {
        parts.pop();
    }
    let n = parts.len();
    for (i, p) in parts.into_iter().enumerate() {
        let text = if strip_cr { p.strip_suffix(b"\r").unwrap_or(p) } else { p };
        v.push(Line { text: text.to_vec(), no_nl: i + 1 == n && !ends_nl });
    }
    v
}

fn compute_ignored_blank(script: &[Edit], a: &[Line], b: &[Line], ignore_blank: bool, ws_blank: bool) -> Vec<bool> {
    let mut ign = vec![false; script.len()];
    if !ignore_blank {
        return ign;
    }
    let is_blank = |s: &[u8]| s.is_empty() || (ws_blank && s.iter().all(|c| matches!(c, b' ' | b'\t' | b'\r' | 0x0b | 0x0c)));
    let mut i = 0;
    while i < script.len() {
        if matches!(script[i], Edit::Eq(..)) {
            i += 1;
            continue;
        }
        let start = i;
        let mut all_blank = true;
        while i < script.len() && !matches!(script[i], Edit::Eq(..)) {
            match script[i] {
                Edit::Del(x) => {
                    if !is_blank(&a[x].text) {
                        all_blank = false;
                    }
                }
                Edit::Ins(y) => {
                    if !is_blank(&b[y].text) {
                        all_blank = false;
                    }
                }
                Edit::Eq(..) => {}
            }
            i += 1;
        }
        if all_blank {
            for slot in &mut ign[start..i] {
                *slot = true;
            }
        }
    }
    ign
}

fn key(l: &Line, o: &Opts) -> (Vec<u8>, bool) {
    let is_ws = |b: u8| matches!(b, b' ' | b'\t' | b'\r' | 0x0b | 0x0c);
    let mut s = if o.ignore_all_ws {
        l.text.iter().copied().filter(|&b| !is_ws(b)).collect::<Vec<u8>>()
    } else if o.ignore_ws_amount {
        let mut end = l.text.len();
        while end > 0 && is_ws(l.text[end - 1]) {
            end -= 1;
        }
        let mut t = Vec::with_capacity(end);
        let mut ws = false;
        for &b in &l.text[..end] {
            if is_ws(b) {
                ws = true;
            } else {
                if ws {
                    t.push(b' ');
                }
                ws = false;
                t.push(b);
            }
        }
        t
    } else {
        l.text.clone()
    };
    if o.ignore_case {
        if let Ok(utf8) = std::str::from_utf8(&s) {
            s = utf8.to_lowercase().into_bytes();
        } else {
            for b in &mut s {
                b.make_ascii_lowercase();
            }
        }
    }
    // Keep `no_nl` out-of-band so embedded NUL bytes never collide with missing trailing newline.
    (s, l.no_nl)
}

#[derive(Clone, Copy, Debug)]
enum Edit {
    Eq(usize, usize),
    Del(usize),
    Ins(usize),
}

fn myers<T: PartialEq>(a: &[T], b: &[T]) -> Vec<Edit> {
    // trim common prefix / suffix first (cheap, and keeps D small)
    let mut pre = 0;
    while pre < a.len() && pre < b.len() && a[pre] == b[pre] {
        pre += 1;
    }
    let mut suf = 0;
    while suf < a.len() - pre && suf < b.len() - pre && a[a.len() - 1 - suf] == b[b.len() - 1 - suf] {
        suf += 1;
    }
    let a2 = &a[pre..a.len() - suf];
    let b2 = &b[pre..b.len() - suf];
    let n = a2.len() as isize;
    let m = b2.len() as isize;
    let max = (n + m) as usize;
    let off = max as isize + 1;
    let mut v = vec![0isize; 2 * max + 3];
    let mut trace: Vec<Vec<isize>> = vec![];
    let mut found = false;
    for d in 0..=max as isize {
        trace.push(v.clone());
        let mut k = -d;
        while k <= d {
            let mut x = if k == -d || (k != d && v[(off + k - 1) as usize] < v[(off + k + 1) as usize]) {
                v[(off + k + 1) as usize]
            } else {
                v[(off + k - 1) as usize] + 1
            };
            let mut y = x - k;
            while x < n && y < m && a2[x as usize] == b2[y as usize] {
                x += 1;
                y += 1;
            }
            v[(off + k) as usize] = x;
            if x >= n && y >= m {
                found = true;
                break;
            }
            k += 2;
        }
        if found {
            break;
        }
    }
    // backtrack
    let mut edits: Vec<Edit> = vec![];
    let (mut x, mut y) = (n, m);
    for d in (0..trace.len() as isize).rev() {
        let v = &trace[d as usize];
        let k = x - y;
        let prev_k = if k == -d || (k != d && v[(off + k - 1) as usize] < v[(off + k + 1) as usize]) { k + 1 } else { k - 1 };
        let prev_x = v[(off + prev_k) as usize];
        let prev_y = prev_x - prev_k;
        while x > prev_x && y > prev_y {
            x -= 1;
            y -= 1;
            edits.push(Edit::Eq(x as usize + pre, y as usize + pre));
        }
        if d > 0 {
            if x == prev_x {
                edits.push(Edit::Ins(prev_y as usize + pre));
            } else {
                edits.push(Edit::Del(prev_x as usize + pre));
            }
        }
        x = prev_x;
        y = prev_y;
    }
    edits.reverse();
    let mut all: Vec<Edit> = (0..pre).map(|i| Edit::Eq(i, i)).collect();
    all.extend(edits);
    for i in 0..suf {
        all.push(Edit::Eq(a.len() - suf + i, b.len() - suf + i));
    }
    all
}

fn push_line(out: &mut Vec<u8>, prefix: &[u8], l: &Line) {
    out.extend_from_slice(prefix);
    out.extend_from_slice(&l.text);
    out.push(b'\n');
    if l.no_nl {
        out.extend_from_slice(b"\\ No newline at end of file\n");
    }
}

fn unified(script: &[Edit], ignored: &[bool], a: &[Line], b: &[Line], ctx: usize, out: &mut Vec<u8>) {
    // indices of non-ignored changed edits
    let changes: Vec<usize> = script
        .iter()
        .enumerate()
        .filter(|(idx, e)| !matches!(e, Edit::Eq(..)) && !ignored[*idx])
        .map(|(i, _)| i)
        .collect();
    let mut i = 0;
    while i < changes.len() {
        let start = changes[i].saturating_sub(ctx);
        let mut end = changes[i];
        let mut j = i;
        while j + 1 < changes.len() && changes[j + 1] <= end + 2 * ctx + 1 {
            j += 1;
            end = changes[j];
        }
        let end = (end + ctx + 1).min(script.len());
        let hunk = &script[start..end];
        // line numbers
        let (mut a0, mut b0) = (None, None);
        let (mut ac, mut bc) = (0, 0);
        for e in hunk {
            match *e {
                Edit::Eq(x, y) => {
                    a0.get_or_insert(x);
                    b0.get_or_insert(y);
                    ac += 1;
                    bc += 1;
                }
                Edit::Del(x) => {
                    a0.get_or_insert(x);
                    ac += 1;
                }
                Edit::Ins(y) => {
                    b0.get_or_insert(y);
                    bc += 1;
                }
            }
        }
        // a hunk with no lines from one side starts *after* the preceding line
        let a_start = match a0 {
            Some(x) => x + 1,
            None => prev_a(script, start),
        };
        let b_start = match b0 {
            Some(y) => y + 1,
            None => prev_b(script, start),
        };
        out.extend_from_slice(b"@@ -");
        if ac == 1 { let _ = write!(out, "{}", a_start); } else { let _ = write!(out, "{},{}", a_start, ac); }
        out.extend_from_slice(b" +");
        if bc == 1 { let _ = write!(out, "{}", b_start); } else { let _ = write!(out, "{},{}", b_start, bc); }
        out.extend_from_slice(b" @@\n");
        for e in hunk {
            match *e {
                Edit::Eq(x, _) => push_line(out, b" ", &a[x]),
                Edit::Del(x) => push_line(out, b"-", &a[x]),
                Edit::Ins(y) => push_line(out, b"+", &b[y]),
            }
        }
        i = j + 1;
    }
}

fn prev_a(script: &[Edit], upto: usize) -> usize {
    let mut n = 0;
    for e in &script[..upto] {
        if matches!(e, Edit::Eq(..) | Edit::Del(_)) {
            n += 1;
        }
    }
    n
}

fn prev_b(script: &[Edit], upto: usize) -> usize {
    let mut n = 0;
    for e in &script[..upto] {
        if matches!(e, Edit::Eq(..) | Edit::Ins(_)) {
            n += 1;
        }
    }
    n
}

fn normal(script: &[Edit], ignored: &[bool], a: &[Line], b: &[Line], out: &mut Vec<u8>) {
    let mut i = 0;
    let (mut na, mut nb) = (0usize, 0usize); // lines consumed so far
    while i < script.len() {
        match script[i] {
            Edit::Eq(..) => {
                na += 1;
                nb += 1;
                i += 1;
            }
            _ => {
                let mut dels = vec![];
                let mut ins = vec![];
                let mut all_ignored = true;
                while i < script.len() && !matches!(script[i], Edit::Eq(..)) {
                    if !ignored[i] {
                        all_ignored = false;
                    }
                    match script[i] {
                        Edit::Del(x) => dels.push(x),
                        Edit::Ins(y) => ins.push(y),
                        _ => {}
                    }
                    i += 1;
                }
                if all_ignored {
                    na += dels.len();
                    nb += ins.len();
                    continue;
                }
                let wr = |out: &mut Vec<u8>, s: usize, c: usize| {
                    if c <= 1 { let _ = write!(out, "{}", s); } else { let _ = write!(out, "{},{}", s, s + c - 1); }
                };
                if !dels.is_empty() && !ins.is_empty() {
                    wr(out, na + 1, dels.len());
                    out.push(b'c');
                    wr(out, nb + 1, ins.len());
                } else if !dels.is_empty() {
                    wr(out, na + 1, dels.len());
                    let _ = write!(out, "d{}", nb);
                } else {
                    let _ = write!(out, "{}a", na);
                    wr(out, nb + 1, ins.len());
                }
                out.push(b'\n');
                for &x in &dels {
                    push_line(out, b"< ", &a[x]);
                }
                if !dels.is_empty() && !ins.is_empty() {
                    out.extend_from_slice(b"---\n");
                }
                for &y in &ins {
                    push_line(out, b"> ", &b[y]);
                }
                na += dels.len();
                nb += ins.len();
            }
        }
    }
}
