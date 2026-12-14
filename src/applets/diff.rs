//! A self-written `diff` (r4): normal and unified (`-u`, `-U N`) output, `-q`, `--label`,
//! `-r` for directories, `-` for stdin, "\ No newline at end of file". Line diff with Myers'
//! O(ND) algorithm. Exit status like GNU diff: 0 same, 1 different, 2 trouble.
use crate::shell::Io;
use std::io::Read;
use std::path::{Path, PathBuf};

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
                io.errf(format_args!("diff: option '{}' requires an argument\n", a));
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
            io.errf(format_args!("diff: unrecognized option '{}'\n", a));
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
    let mut out = String::new();
    let st = diff_paths(&files[0], &files[1], &o, io, &cwd, &mut out, true);
    io.out(&out);
    st
}

fn diff_paths(a: &str, b: &str, o: &Opts, io: &Io, cwd: &Path, out: &mut String, top: bool) -> i32 {
    let pa = crate::path::resolve(cwd, a);
    let pb = crate::path::resolve(cwd, b);
    let (da, db) = (a != "-" && pa.is_dir(), b != "-" && pb.is_dir());
    if da && db {
        return diff_dirs(a, b, &pa, &pb, o, io, cwd, out);
    }
    // `diff file dir` compares with dir/file
    let (a, b) = if da && !db {
        let base = Path::new(b).file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
        (format!("{}/{}", a.trim_end_matches('/'), base), b.to_string())
    } else if db && !da {
        let base = Path::new(a).file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
        (a.to_string(), format!("{}/{}", b.trim_end_matches('/'), base))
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
        out.push_str(&format!("Binary files {} and {} differ\n", a, b));
        return 1;
    }
    let la = split_lines(&ta, o.strip_trailing_cr);
    let lb = split_lines(&tb, o.strip_trailing_cr);
    let ka: Vec<String> = la.iter().map(|l| key(l, o)).collect();
    let kb: Vec<String> = lb.iter().map(|l| key(l, o)).collect();
    let script = myers(&ka, &kb);
    let ignored = compute_ignored_blank(&script, &la, &lb, o.ignore_blank, o.ignore_all_ws || o.ignore_ws_amount);
    if !script.iter().enumerate().any(|(idx, e)| !matches!(e, Edit::Eq(..)) && !ignored[idx]) {
        return 0;
    }
    if o.brief {
        out.push_str(&format!("Files {} and {} differ\n", a, b));
        return 1;
    }
    if !top {
        out.push_str(&format!(
            "diff -r{}{} {} {}\n",
            if o.unified.is_some() { "u" } else { "" },
            if o.new_file { "N" } else { "" },
            a,
            b
        ));
    }
    if let Some(ctx) = o.unified {
        let la_label = o.labels.first().cloned().unwrap_or_else(|| {
            if a_missing {
                format!("{}\t1970-01-01 00:00:00.000000000 +0000", a)
            } else {
                format!("{}\t{}", a, mtime(&a, cwd))
            }
        });
        let lb_label = o.labels.get(1).cloned().unwrap_or_else(|| {
            if b_missing {
                format!("{}\t1970-01-01 00:00:00.000000000 +0000", b)
            } else {
                format!("{}\t{}", b, mtime(&b, cwd))
            }
        });
        out.push_str(&format!("--- {}\n+++ {}\n", la_label, lb_label));
        unified(&script, &ignored, &la, &lb, ctx, out);
    } else {
        normal(&script, &ignored, &la, &lb, out);
    }
    1
}

fn diff_dir_one_side(a: &str, b: &str, dir_path: &Path, o: &Opts, io: &Io, cwd: &Path, out: &mut String) -> i32 {
    let mut entries: Vec<String> = std::fs::read_dir(dir_path)
        .map(|r| r.filter_map(|e| e.ok()).map(|e| e.file_name().to_string_lossy().into_owned()).collect())
        .unwrap_or_default();
    crate::applets::sort_strs(&mut entries);
    let mut st = 0;
    for n in entries {
        let sa = format!("{}/{}", a.trim_end_matches('/'), n);
        let sb = format!("{}/{}", b.trim_end_matches('/'), n);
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

fn diff_dirs(a: &str, b: &str, pa: &Path, pb: &Path, o: &Opts, io: &Io, cwd: &Path, out: &mut String) -> i32 {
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
        let sa = format!("{}/{}", a.trim_end_matches('/'), n);
        let sb = format!("{}/{}", b.trim_end_matches('/'), n);
        if ia && !ib {
            if o.new_file {
                let sub = pa.join(&n);
                if sub.is_dir() {
                    if o.recursive {
                        st = st.max(diff_dir_one_side(&sa, &sb, &sub, o, io, cwd, out));
                    } else {
                        out.push_str(&format!("Only in {}: {}\n", a.trim_end_matches('/'), n));
                        st = st.max(1);
                    }
                } else {
                    st = st.max(diff_paths(&sa, &sb, o, io, cwd, out, false));
                }
            } else {
                out.push_str(&format!("Only in {}: {}\n", a.trim_end_matches('/'), n));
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
                        out.push_str(&format!("Only in {}: {}\n", b.trim_end_matches('/'), n));
                        st = st.max(1);
                    }
                } else {
                    st = st.max(diff_paths(&sa, &sb, o, io, cwd, out, false));
                }
            } else {
                out.push_str(&format!("Only in {}: {}\n", b.trim_end_matches('/'), n));
                st = st.max(1);
            }
            continue;
        }
        let (xa, xb) = (pa.join(&n).is_dir(), pb.join(&n).is_dir());
        if xa && xb {
            if o.recursive {
                st = st.max(diff_dirs(&sa, &sb, &pa.join(&n), &pb.join(&n), o, io, cwd, out));
            } else {
                out.push_str(&format!("Common subdirectories: {} and {}\n", sa, sb));
            }
        } else if xa != xb {
            out.push_str(&format!("File {} is a {} while file {} is a {}\n", sa, if xa { "directory" } else { "regular file" }, sb, if xb { "directory" } else { "regular file" }));
            st = st.max(1);
        } else {
            st = st.max(diff_paths(&sa, &sb, o, io, cwd, out, false));
        }
    }
    st
}

fn mtime(p: &str, cwd: &Path) -> String {
    let t = if p == "-" {
        std::time::SystemTime::now()
    } else {
        std::fs::metadata(crate::path::resolve(cwd, p)).and_then(|m| m.modified()).unwrap_or(std::time::SystemTime::now())
    };
    let d = t.duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    let secs = d.as_secs() as i64;
    let (y, mo, da) = civil(secs.div_euclid(86400));
    let r = secs.rem_euclid(86400);
    format!("{:04}-{:02}-{:02} {:02}:{:02}:{:02}.{:09} +0000", y, mo, da, r / 3600, r % 3600 / 60, r % 60, d.subsec_nanos())
}

/// days since 1970-01-01 -> (year, month, day)
fn civil(z: i64) -> (i64, u32, u32) {
    let z = z + 719468;
    let era = z.div_euclid(146097);
    let doe = z.rem_euclid(146097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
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

/// Lines without their "\n"; the last element records whether the file ended without newline.
struct Line {
    text: String,
    no_nl: bool,
}

fn split_lines(b: &[u8], strip_cr: bool) -> Vec<Line> {
    let s = String::from_utf8_lossy(b);
    let mut v: Vec<Line> = vec![];
    if s.is_empty() {
        return v;
    }
    let mut parts: Vec<&str> = s.split('\n').collect();
    let ends_nl = s.ends_with('\n');
    if ends_nl {
        parts.pop();
    }
    let n = parts.len();
    for (i, p) in parts.into_iter().enumerate() {
        let text = if strip_cr { p.strip_suffix('\r').unwrap_or(p) } else { p };
        v.push(Line { text: text.to_string(), no_nl: i + 1 == n && !ends_nl });
    }
    v
}

fn compute_ignored_blank(script: &[Edit], a: &[Line], b: &[Line], ignore_blank: bool, ws_blank: bool) -> Vec<bool> {
    let mut ign = vec![false; script.len()];
    if !ignore_blank {
        return ign;
    }
    let is_blank = |s: &str| s.is_empty() || (ws_blank && s.bytes().all(|c| matches!(c, b' ' | b'\t' | b'\r' | 0x0b | 0x0c)));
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

fn key(l: &Line, o: &Opts) -> String {
    let mut s = l.text.clone();
    if o.ignore_all_ws {
        s.retain(|c| !c.is_whitespace());
    } else if o.ignore_ws_amount {
        let mut t = String::new();
        let mut ws = false;
        for c in s.trim_end().chars() {
            if c.is_whitespace() {
                ws = true;
            } else {
                if ws {
                    t.push(' ');
                }
                ws = false;
                t.push(c);
            }
        }
        s = t;
    }
    if o.ignore_case {
        s = s.to_lowercase();
    }
    // a missing final newline is a difference
    if l.no_nl {
        s.push('\u{0}');
    }
    s
}

#[derive(Clone, Copy, Debug)]
enum Edit {
    Eq(usize, usize),
    Del(usize),
    Ins(usize),
}

fn myers(a: &[String], b: &[String]) -> Vec<Edit> {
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

fn push_line(out: &mut String, prefix: &str, l: &Line) {
    out.push_str(prefix);
    out.push_str(&l.text);
    out.push('\n');
    if l.no_nl {
        out.push_str("\\ No newline at end of file\n");
    }
}

fn unified(script: &[Edit], ignored: &[bool], a: &[Line], b: &[Line], ctx: usize, out: &mut String) {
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
        let range = |s: usize, c: usize| if c == 1 { format!("{}", s) } else { format!("{},{}", if c == 0 { s } else { s }, c) };
        out.push_str(&format!("@@ -{} +{} @@\n", range(a_start, ac), range(b_start, bc)));
        for e in hunk {
            match *e {
                Edit::Eq(x, _) => push_line(out, " ", &a[x]),
                Edit::Del(x) => push_line(out, "-", &a[x]),
                Edit::Ins(y) => push_line(out, "+", &b[y]),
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

fn normal(script: &[Edit], ignored: &[bool], a: &[Line], b: &[Line], out: &mut String) {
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
                let r = |s: usize, c: usize| if c <= 1 { format!("{}", s) } else { format!("{},{}", s, s + c - 1) };
                let cmd = if !dels.is_empty() && !ins.is_empty() {
                    format!("{}c{}", r(na + 1, dels.len()), r(nb + 1, ins.len()))
                } else if !dels.is_empty() {
                    format!("{}d{}", r(na + 1, dels.len()), nb)
                } else {
                    format!("{}a{}", na, r(nb + 1, ins.len()))
                };
                out.push_str(&cmd);
                out.push('\n');
                for &x in &dels {
                    push_line(out, "< ", &a[x]);
                }
                if !dels.is_empty() && !ins.is_empty() {
                    out.push_str("---\n");
                }
                for &y in &ins {
                    push_line(out, "> ", &b[y]);
                }
                na += dels.len();
                nb += ins.len();
            }
        }
    }
}
