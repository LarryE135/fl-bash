//! A self-written `grep` covering the commonly used GNU options, on top of the `regex` crate.
use regex::bytes::Regex;
use std::io::BufRead;
use std::io::Write;

// In-process support: the shell can run grep on its own thread (see fast.rs). Everything that
// would touch process-global state (cwd, stdin/stdout/stderr) goes through this context instead.
thread_local! {
    static CWD: std::cell::RefCell<std::path::PathBuf> = std::cell::RefCell::new(std::path::PathBuf::new());
    static ERR: std::cell::RefCell<Option<crate::shell::Fd>> = const { std::cell::RefCell::new(None) };
}

fn err_line(s: String) {
    ERR.with(|e| {
        if let Some(f) = e.borrow().as_ref() {
            let _ = (&**f).write_all(format!("{}\n", s).as_bytes());
        }
    });
}

macro_rules! eprintln {
    ($($t:tt)*) => { err_line(format!($($t)*)) };
}

/// Resolve a path operand against the shell's current directory.
fn rp(s: &str) -> std::path::PathBuf {
    CWD.with(|c| crate::path::resolve(&c.borrow(), s))
}

/// POSIX ERE -> Rust regex syntax (bracket expressions, `\<` `\>`, literal `{`).
pub fn ere_to_rust(s: &str) -> String {
    let c: Vec<char> = s.chars().collect();
    let mut o = String::new();
    let mut i = 0;
    while i < c.len() {
        match c[i] {
            '\\' if i + 1 < c.len() => {
                match c[i + 1] {
                    '<' | '>' => o.push_str("\\b"),
                    d if d.is_ascii_digit() && d != '0' => o.push_str(&format!("\\{}", d)), // backref: unsupported, regex will error
                    x => {
                        o.push('\\');
                        o.push(x);
                    }
                }
                i += 2;
            }
            '[' => {
                // bracket expression
                let mut j = i + 1;
                let mut cls = String::from("[");
                if j < c.len() && (c[j] == '^' || c[j] == '!') {
                    cls.push('^');
                    j += 1;
                }
                if j < c.len() && c[j] == ']' {
                    cls.push_str("\\]");
                    j += 1;
                }
                let mut closed = false;
                while j < c.len() {
                    if c[j] == ']' {
                        closed = true;
                        j += 1;
                        break;
                    }
                    if c[j] == '[' && j + 1 < c.len() && (c[j + 1] == ':' || c[j + 1] == '.' || c[j + 1] == '=') {
                        let kind = c[j + 1];
                        let mut k = j + 2;
                        while k + 1 < c.len() && !(c[k] == kind && c[k + 1] == ']') {
                            k += 1;
                        }
                        let inner: String = c[j + 2..k.min(c.len())].iter().collect();
                        if kind == ':' {
                            cls.push_str(&format!("[:{}:]", inner));
                        } else {
                            cls.push_str(&regex::escape(&inner));
                        }
                        j = k + 2;
                        continue;
                    }
                    match c[j] {
                        '\\' | '[' | '&' | '~' => {
                            cls.push('\\');
                            cls.push(c[j]);
                        }
                        x => cls.push(x),
                    }
                    j += 1;
                }
                if closed {
                    cls.push(']');
                    o.push_str(&cls);
                    i = j;
                } else {
                    o.push('[');
                    i += 1;
                }
            }
            '{' => {
                // valid interval?
                let mut j = i + 1;
                while j < c.len() && (c[j].is_ascii_digit() || c[j] == ',') {
                    j += 1;
                }
                if j < c.len() && c[j] == '}' && j > i + 1 && c[i + 1].is_ascii_digit() && !o.is_empty() {
                    o.extend(c[i..=j].iter());
                    i = j + 1;
                } else {
                    o.push_str("\\{");
                    i += 1;
                }
            }
            '}' => {
                o.push_str("\\}");
                i += 1;
            }
            x => {
                o.push(x);
                i += 1;
            }
        }
    }
    o
}

/// POSIX BRE -> ERE.
pub fn bre_to_ere(s: &str) -> String {
    let c: Vec<char> = s.chars().collect();
    let mut o = String::new();
    let mut i = 0;
    let mut at_start = true;
    while i < c.len() {
        let ch = c[i];
        if ch == '\\' && i + 1 < c.len() {
            let n = c[i + 1];
            match n {
                '(' | ')' | '{' | '}' | '|' | '+' | '?' => o.push(n),
                _ => {
                    o.push('\\');
                    o.push(n);
                }
            }
            at_start = n == '(' || n == '|';
            i += 2;
            continue;
        }
        match ch {
            '(' | ')' | '{' | '}' | '|' | '+' | '?' => {
                o.push('\\');
                o.push(ch);
            }
            '*' if at_start => o.push_str("\\*"),
            '^' if !at_start => o.push_str("\\^"),
            '$' if i + 1 < c.len() && !(c[i + 1] == '\\' && i + 2 < c.len() && (c[i + 2] == ')' || c[i + 2] == '|')) => o.push_str("\\$"),
            '[' => {
                // copy bracket expression verbatim
                let st = i;
                let mut j = i + 1;
                if j < c.len() && (c[j] == '^' || c[j] == '!') {
                    j += 1;
                }
                if j < c.len() && c[j] == ']' {
                    j += 1;
                }
                while j < c.len() && c[j] != ']' {
                    if c[j] == '[' && j + 1 < c.len() && c[j + 1] == ':' {
                        while j + 1 < c.len() && !(c[j] == ':' && c[j + 1] == ']') {
                            j += 1;
                        }
                        j += 1;
                    }
                    j += 1;
                }
                let end = j.min(c.len() - 1);
                o.extend(c[st..=end].iter());
                i = end + 1;
                at_start = false;
                continue;
            }
            _ => o.push(ch),
        }
        at_start = ch == '^' && at_start;
        i += 1;
    }
    o
}

#[derive(Default)]
struct Opts {
    invert: bool,
    icase: bool,
    number: bool,
    count: bool,
    list: bool,
    list_non: bool,
    quiet: bool,
    nomsg: bool,
    recursive: bool,
    only: bool,
    word: bool,
    line: bool,
    with_name: Option<bool>,
    after: usize,
    before: usize,
    max: Option<usize>,
    mode: char, // G E F P
    include: Vec<String>,
    exclude: Vec<String>,
    exclude_dir: Vec<String>,
    text: bool,
    null: bool,
}

pub fn main(args: Vec<String>) -> i32 {
    let io = crate::shell::Io::from_std();
    run(args, &io, std::env::current_dir().unwrap_or_default())
}

/// Run grep with the given file descriptors and working directory (process or in-process).
pub fn run(args: Vec<String>, io: &crate::shell::Io, cwd: std::path::PathBuf) -> i32 {
    CWD.with(|c| *c.borrow_mut() = cwd);
    ERR.with(|e| *e.borrow_mut() = io.fds[2].clone());
    let st = run_inner(args, io);
    ERR.with(|e| *e.borrow_mut() = None);
    st
}

fn run_inner(args: Vec<String>, io: &crate::shell::Io) -> i32 {
    let mut o = Opts { mode: 'G', ..Default::default() };
    let mut pats: Vec<String> = vec![];
    let mut files: Vec<String> = vec![];
    let mut i = 0;
    let mut have_e = false;
    let mut opts_done = false;
    let need = |i: &mut usize, args: &Vec<String>, name: &str| -> Option<String> {
        *i += 1;
        match args.get(*i) {
            Some(v) => Some(v.clone()),
            None => {
                eprintln!("grep: option requires an argument -- '{}'", name);
                None
            }
        }
    };
    while i < args.len() {
        let a = args[i].clone();
        if opts_done || !a.starts_with('-') || a == "-" {
            if !have_e && pats.is_empty() {
                pats.push(a);
            } else {
                files.push(a);
            }
            i += 1;
            continue;
        }
        if a == "--" {
            opts_done = true;
            i += 1;
            continue;
        }
        if let Some(long) = a.strip_prefix("--") {
            let (k, v) = match long.split_once('=') {
                Some((k, v)) => (k, Some(v.to_string())),
                None => (long, None),
            };
            match k {
                "invert-match" => o.invert = true,
                "ignore-case" => o.icase = true,
                "line-number" => o.number = true,
                "count" => o.count = true,
                "files-with-matches" => o.list = true,
                "files-without-match" => o.list_non = true,
                "quiet" | "silent" => o.quiet = true,
                "no-messages" => o.nomsg = true,
                "recursive" | "dereference-recursive" => o.recursive = true,
                "only-matching" => o.only = true,
                "word-regexp" => o.word = true,
                "line-regexp" => o.line = true,
                "with-filename" => o.with_name = Some(true),
                "no-filename" => o.with_name = Some(false),
                "extended-regexp" => o.mode = 'E',
                "fixed-strings" => o.mode = 'F',
                "basic-regexp" => o.mode = 'G',
                "perl-regexp" => o.mode = 'P',
                "text" => o.text = true,
                "null" => o.null = true,
                "color" | "colour" | "line-buffered" | "binary-files" => {}
                "include" | "exclude" | "exclude-dir" | "regexp" | "file" | "max-count" | "after-context" | "before-context" | "context" => {
                    let v = match v {
                        Some(v) => v,
                        None => match need(&mut i, &args, k) {
                            Some(v) => v,
                            None => return 2,
                        },
                    };
                    match k {
                        "include" => o.include.push(v),
                        "exclude" => o.exclude.push(v),
                        "exclude-dir" => o.exclude_dir.push(v),
                        "regexp" => {
                            pats.push(v);
                            have_e = true;
                        }
                        "file" => match std::fs::read_to_string(rp(&v)) {
                            Ok(t) => {
                                pats.extend(t.lines().map(|s| s.to_string()));
                                have_e = true;
                            }
                            Err(e) => {
                                eprintln!("grep: {}: {}", v, crate::shell::io_err_text(&e));
                                return 2;
                            }
                        },
                        "max-count" => o.max = v.parse().ok(),
                        "after-context" => o.after = v.parse().unwrap_or(0),
                        "before-context" => o.before = v.parse().unwrap_or(0),
                        _ => {
                            o.after = v.parse().unwrap_or(0);
                            o.before = o.after;
                        }
                    }
                }
                _ => {
                    eprintln!("grep: unrecognized option '{}'", a);
                    return 2;
                }
            }
            i += 1;
            continue;
        }
        let cs: Vec<char> = a[1..].chars().collect();
        let mut k = 0;
        while k < cs.len() {
            let c = cs[k];
            let rest: String = cs[k + 1..].iter().collect();
            let take = |i: &mut usize| -> Option<String> {
                if !rest.is_empty() {
                    Some(rest.clone())
                } else {
                    need(i, &args, &c.to_string())
                }
            };
            match c {
                'i' | 'y' => o.icase = true,
                'v' => o.invert = true,
                'n' => o.number = true,
                'c' => o.count = true,
                'l' => o.list = true,
                'L' => o.list_non = true,
                'q' => o.quiet = true,
                's' => o.nomsg = true,
                'r' | 'R' => o.recursive = true,
                'o' => o.only = true,
                'w' => o.word = true,
                'x' => o.line = true,
                'H' => o.with_name = Some(true),
                'h' => o.with_name = Some(false),
                'E' => o.mode = 'E',
                'F' => o.mode = 'F',
                'G' => o.mode = 'G',
                'P' => o.mode = 'P',
                'a' => o.text = true,
                'I' | 'U' | 'b' | 'u' => {}
                'Z' => o.null = true,
                'e' | 'f' | 'm' | 'A' | 'B' | 'C' => {
                    let v = match take(&mut i) {
                        Some(v) => v,
                        None => return 2,
                    };
                    match c {
                        'e' => {
                            pats.push(v);
                            have_e = true;
                        }
                        'f' => match std::fs::read_to_string(rp(&v)) {
                            Ok(t) => {
                                pats.extend(t.lines().map(|s| s.to_string()));
                                have_e = true;
                            }
                            Err(e) => {
                                eprintln!("grep: {}: {}", v, crate::shell::io_err_text(&e));
                                return 2;
                            }
                        },
                        'm' => o.max = v.parse().ok(),
                        'A' => o.after = v.parse().unwrap_or(0),
                        'B' => o.before = v.parse().unwrap_or(0),
                        _ => {
                            o.after = v.parse().unwrap_or(0);
                            o.before = o.after;
                        }
                    }
                    break;
                }
                d if d.is_ascii_digit() => {
                    let num: String = cs[k..].iter().take_while(|c| c.is_ascii_digit()).collect();
                    o.after = num.parse().unwrap_or(0);
                    o.before = o.after;
                    k += num.len();
                    continue;
                }
                _ => {
                    eprintln!("grep: invalid option -- '{}'", c);
                    eprintln!("Usage: grep [OPTION]... PATTERNS [FILE]...");
                    return 2;
                }
            }
            k += 1;
        }
        i += 1;
    }
    if pats.is_empty() {
        eprintln!("Usage: grep [OPTION]... PATTERNS [FILE]...");
        return 2;
    }
    // a pattern containing newlines is several patterns
    let pats: Vec<String> = pats.iter().flat_map(|p| p.split('\n').map(|s| s.to_string()).collect::<Vec<_>>()).collect();
    let parts: Vec<String> = pats
        .iter()
        .map(|p| match o.mode {
            'F' => regex::escape(p),
            'E' => ere_to_rust(p),
            'P' => p.clone(),
            _ => ere_to_rust(&bre_to_ere(p)),
        })
        .collect();
    let mut src = if parts.len() == 1 { parts[0].clone() } else { parts.iter().map(|p| format!("(?:{})", p)).collect::<Vec<_>>().join("|") };
    if o.word {
        src = format!(r"\b(?:{})\b", src);
    }
    if o.line {
        src = format!("^(?:{})$", src);
    }
    if o.icase {
        src = format!("(?i){}", src);
    }
    let re = match regex::bytes::RegexBuilder::new(&src).multi_line(false).unicode(true).build() {
        Ok(r) => r,
        Err(e) => {
            let msg = e.to_string();
            let short = msg.lines().last().unwrap_or("invalid regular expression").trim().to_string();
            eprintln!("grep: {}", short.trim_start_matches("error: "));
            return 2;
        }
    };
    if files.is_empty() {
        files.push(if o.recursive { ".".into() } else { "-".into() });
    }
    let multi = files.len() > 1 || o.recursive;
    let show_name = o.with_name.unwrap_or(multi);
    let out_fd = match io.fds[1].clone() {
        Some(f) => f,
        None => return 2,
    };
    let mut out = std::io::BufWriter::with_capacity(64 * 1024, &*out_fd);
    let mut any = false;
    let mut err = false;
    let mut targets: Vec<String> = vec![];
    for f in &files {
        if f != "-" && o.recursive && rp(f).is_dir() {
            walk(f, &o, &mut targets);
        } else {
            targets.push(f.clone());
        }
    }
    for f in targets {
        // r4: stream the input line by line instead of reading it all first, so
        // `producer | grep -q x` / `grep -m1` stop (and close the pipe) at the first match.
        let name = if f == "-" { "(standard input)".to_string() } else { f.clone() };
        let res = if f == "-" {
            match io.fds[0].as_deref() {
                Some(fd) => {
                    let mut rd = std::io::BufReader::with_capacity(64 * 1024, fd);
                    grep_stream(&re, &mut rd, &name, show_name, &o, &mut out)
                }
                None => Ok(false),
            }
        } else {
            let p = rp(&f);
            if p.is_dir() {
                if !o.nomsg {
                    eprintln!("grep: {}: Is a directory", f);
                }
                continue;
            }
            match std::fs::File::open(&p) {
                Ok(fh) => {
                    let mut rd = std::io::BufReader::with_capacity(64 * 1024, fh);
                    grep_stream(&re, &mut rd, &name, show_name, &o, &mut out)
                }
                Err(e) => {
                    if !o.nomsg {
                        eprintln!("grep: {}: {}", f, crate::shell::io_err_text(&e));
                    }
                    err = true;
                    continue;
                }
            }
        };
        let m = match res {
            Ok(m) => m,
            Err(()) => return 141, // reader of our output went away (SIGPIPE in bash)
        };
        if m {
            any = true;
            if o.quiet {
                let _ = out.flush();
                return 0;
            }
        }
    }
    if let Err(e) = out.flush() {
        if e.kind() == std::io::ErrorKind::BrokenPipe || e.raw_os_error() == Some(232) {
            return 141;
        }
    }
    if err && !(o.quiet && any) {
        return 2;
    }
    if any {
        0
    } else {
        1
    }
}

fn walk(dir: &str, o: &Opts, out: &mut Vec<String>) {
    let p = rp(dir);
    let mut entries: Vec<_> = match std::fs::read_dir(&p) {
        Ok(rd) => rd.filter_map(|e| e.ok()).collect(),
        Err(e) => {
            if !o.nomsg {
                eprintln!("grep: {}: {}", dir, crate::shell::io_err_text(&e));
            }
            return;
        }
    };
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        let name = e.file_name().to_string_lossy().to_string();
        let full = if dir == "." && false { name.clone() } else if dir.ends_with('/') { format!("{}{}", dir, name) } else { format!("{}/{}", dir, name) };
        let ft = match e.file_type() {
            Ok(t) => t,
            Err(_) => continue,
        };
        if ft.is_dir() {
            if o.exclude_dir.iter().any(|g| crate::pattern::compile_str(g).matches(&name)) {
                continue;
            }
            walk(&full, o, out);
        } else if ft.is_file() {
            if !o.include.is_empty() && !o.include.iter().any(|g| crate::pattern::compile_str(g).matches(&name)) {
                continue;
            }
            if o.exclude.iter().any(|g| crate::pattern::compile_str(g).matches(&name)) {
                continue;
            }
            out.push(full);
        }
    }
}

fn is_broken(e: &std::io::Error) -> bool {
    e.kind() == std::io::ErrorKind::BrokenPipe || e.raw_os_error() == Some(232)
}

/// Grep one input. Ok(matched) or Err(()) when writing hit a closed pipe.
fn grep_stream(re: &Regex, rd: &mut dyn BufRead, name: &str, show_name: bool, o: &Opts, out: &mut impl Write) -> Result<bool, ()> {
    let binary = !o.text && rd.fill_buf().map(|b| b[..b.len().min(8192)].contains(&0)).unwrap_or(false);
    let mut count = 0usize;
    let mut last_printed: Option<usize> = None;
    let mut pending_after = 0usize;
    let sep = if o.null { "\0" } else { ":" };
    let mut printed_any_group = false;
    let mut before: std::collections::VecDeque<(usize, Vec<u8>)> = std::collections::VecDeque::new();
    let mut buf: Vec<u8> = Vec::with_capacity(256);
    let mut ln = 0usize;
    let mut stop_after_context = false;
    loop {
        buf.clear();
        match rd.read_until(b'\n', &mut buf) {
            Ok(0) => break,
            Ok(_) => {}
            Err(_) => break,
        }
        if buf.last() == Some(&b'\n') {
            buf.pop();
        }
        let raw: &[u8] = &buf;
        let cur = ln;
        ln += 1;
        if stop_after_context {
            if pending_after > 0 {
                print_line(out, name, show_name, o.number, cur + 1, raw, '-').map_err(|_| ())?;
                pending_after -= 1;
                continue;
            }
            break;
        }
        let line = raw.strip_suffix(b"\r").unwrap_or(raw);
        let is_match = re.is_match(line) != o.invert;
        if is_match {
            count += 1;
            if o.quiet {
                return Ok(true);
            }
            if o.list || o.list_non || o.count {
                if o.max.map_or(false, |m| count >= m) || o.list {
                    if o.list || o.list_non {
                        break;
                    }
                    if o.max.map_or(false, |m| count >= m) {
                        break;
                    }
                }
                continue;
            }
            if binary {
                writeln!(out, "Binary file {} matches", name).map_err(|_| ())?;
                return Ok(true);
            }
            if o.before > 0 || o.after > 0 {
                let start = cur.saturating_sub(o.before);
                let gap = match last_printed {
                    Some(lp) => lp + 1 < start,
                    None => printed_any_group,
                };
                if gap {
                    writeln!(out, "--").map_err(|_| ())?;
                }
                for (c, l) in before.iter() {
                    if *c >= start && last_printed.map_or(true, |lp| *c > lp) {
                        print_line(out, name, show_name, o.number, c + 1, l, '-').map_err(|_| ())?;
                    }
                }
                before.clear();
            }
            if o.only && !o.invert {
                for m in re.find_iter(line) {
                    if m.as_bytes().is_empty() {
                        continue;
                    }
                    let r: std::io::Result<()> = (|| {
                        if show_name {
                            write!(out, "{}{}", name, sep)?;
                        }
                        if o.number {
                            write!(out, "{}:", cur + 1)?;
                        }
                        out.write_all(m.as_bytes())?;
                        out.write_all(b"\n")
                    })();
                    r.map_err(|_| ())?;
                }
            } else if !o.only {
                print_line(out, name, show_name, o.number, cur + 1, raw, ':').map_err(|_| ())?;
            }
            last_printed = Some(cur);
            printed_any_group = true;
            pending_after = o.after;
            if o.max.map_or(false, |m| count >= m) {
                stop_after_context = true; // trailing context still printed
            }
        } else if pending_after > 0 {
            print_line(out, name, show_name, o.number, cur + 1, raw, '-').map_err(|_| ())?;
            last_printed = Some(cur);
            pending_after -= 1;
        } else if o.before > 0 {
            if before.len() == o.before {
                before.pop_front();
            }
            before.push_back((cur, raw.to_vec()));
        }
    }
    let r: std::io::Result<()> = (|| {
        if o.count {
            if show_name {
                writeln!(out, "{}{}{}", name, sep, count)?;
            } else {
                writeln!(out, "{}", count)?;
            }
        }
        if o.list && count > 0 {
            write!(out, "{}{}", name, if o.null { "\0" } else { "\n" })?;
        }
        if o.list_non && count == 0 {
            write!(out, "{}{}", name, if o.null { "\0" } else { "\n" })?;
        }
        Ok(())
    })();
    if let Err(e) = r {
        if is_broken(&e) {
            return Err(());
        }
    }
    if o.list_non {
        return Ok(count == 0);
    }
    Ok(count > 0)
}

fn print_line(out: &mut impl Write, name: &str, show_name: bool, number: bool, ln: usize, line: &[u8], sepc: char) -> std::io::Result<()> {
    if show_name {
        write!(out, "{}{}", name, sepc)?;
    }
    if number {
        write!(out, "{}{}", ln, sepc)?;
    }
    out.write_all(line)?;
    out.write_all(b"\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn conv() {
        assert_eq!(bre_to_ere(r"a\(b\)\{2\}"), "a(b){2}");
        assert_eq!(bre_to_ere("a+b?"), r"a\+b\?");
        assert_eq!(bre_to_ere("^*x"), r"^\*x");
        assert!(Regex::new(&ere_to_rust("[[:digit:]]+")).unwrap().is_match(b"a12"));
        assert!(Regex::new(&ere_to_rust(r"\<foo\>")).unwrap().is_match(b"a foo b"));
        assert!(Regex::new(&ere_to_rust("a{")).is_ok());
        assert!(Regex::new(&ere_to_rust(r"[\]")).is_ok());
    }
}
