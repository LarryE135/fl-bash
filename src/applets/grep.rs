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

#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum BinMode {
    #[default]
    Binary,
    Text,
    WithoutMatch,
}

struct GrepRegex {
    utf8: Regex,
    src: String,
    bytes_only: bool,
    bytes: std::sync::OnceLock<Option<Regex>>,
}

impl GrepRegex {
    fn new(src: String, bytes_only: bool) -> Result<Self, regex::Error> {
        let utf8 = regex::bytes::RegexBuilder::new(&src)
            .multi_line(false)
            .unicode(!bytes_only)
            .build()?;
        Ok(Self { utf8, src, bytes_only, bytes: std::sync::OnceLock::new() })
    }
    #[inline]
    fn pick(&self, line: &[u8]) -> &Regex {
        if self.bytes_only || line.is_ascii() || std::str::from_utf8(line).is_ok() {
            &self.utf8
        } else {
            self.bytes
                .get_or_init(|| {
                    regex::bytes::RegexBuilder::new(&self.src)
                        .multi_line(false)
                        .unicode(false)
                        .build()
                        .ok()
                })
                .as_ref()
                .unwrap_or(&self.utf8)
        }
    }
    #[inline]
    fn is_match_ascii(&self, line: &[u8], ascii_hint: bool) -> bool {
        if self.bytes_only || ascii_hint {
            self.utf8.is_match(line)
        } else {
            self.pick(line).is_match(line)
        }
    }
    #[inline]
    fn find_iter<'r, 't>(&'r self, line: &'t [u8]) -> regex::bytes::Matches<'r, 't> {
        self.pick(line).find_iter(line)
    }
}

/// Fast 8-byte SWAR record delimiter search (stays fast even under `opt-level = "z"`).
#[inline]
fn find_delim(hay: &[u8], delim: u8) -> Option<usize> {
    let mut i = 0usize;
    let len = hay.len();
    const LO: u64 = 0x0101_0101_0101_0101;
    const HI: u64 = 0x8080_8080_8080_8080;
    let mask = LO * u64::from(delim);
    while i + 8 <= len {
        let chunk: [u8; 8] = hay[i..i + 8].try_into().unwrap();
        let w = u64::from_le_bytes(chunk) ^ mask;
        let m = w.wrapping_sub(LO) & !w & HI;
        if m != 0 {
            return Some(i + (m.trailing_zeros() as usize >> 3));
        }
        i += 8;
    }
    while i < len {
        if hay[i] == delim {
            return Some(i);
        }
        i += 1;
    }
    None
}

#[derive(Default)]
struct Opts {
    invert: bool,
    icase: bool,
    number: bool,
    byte_offset: bool,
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
    has_context: bool,
    max: Option<usize>,
    mode: char, // G E F P
    include: Vec<String>,
    exclude: Vec<String>,
    exclude_dir: Vec<String>,
    bin_mode: BinMode,
    binary_raw: bool,
    color: bool,
    null: bool, // -Z: filename terminator
    zero: bool, // -z: record terminator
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
    let mut patterns = Vec::new();
    let mut files = Vec::new();
    let mut explicit = false;
    let mut context = 0;
    let (mut before, mut after) = (None, None);
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        if arg == "--" {
            files.extend(args);
            break;
        }
        if !arg.starts_with('-') || arg == "-" {
            files.push(arg);
            continue;
        }
        // Translate long names once, then share the short option/argument parser.
        let mut attached = None;
        let mut opts = if let Some(long) = arg.strip_prefix("--") {
            let key = match long.split_once('=') {
                Some((k, v)) => { attached = Some(v); k }
                None => long,
            };
            let opt = match key {
                "invert-match" => "v", "ignore-case" => "i", "line-number" => "n",
                "count" => "c", "files-with-matches" => "l", "files-without-match" => "L",
                "quiet" | "silent" => "q", "no-messages" => "s",
                "recursive" | "dereference-recursive" => "r", "only-matching" => "o",
                "word-regexp" => "w", "line-regexp" => "x", "with-filename" => "H",
                "no-filename" => "h", "extended-regexp" => "E", "fixed-strings" => "F",
                "basic-regexp" => "G", "perl-regexp" => "P", "text" => "a", "binary" => "U",
                "byte-offset" => "b", "null" => "Z", "null-data" => "z",
                "line-buffered" | "unix-byte-offsets" => "u",
                "regexp" => "e", "file" => "f", "max-count" => "m",
                "after-context" => "A", "before-context" => "B", "context" => "C",
                "color" | "colour" => {
                    o.color = match attached {
                        None | Some("always" | "yes" | "force") => true,
                        Some("never" | "no" | "none" | "auto" | "tty" | "if-tty") => false,
                        Some(bad) => {
                            eprintln!("grep: invalid argument '{}' for '--{}'", bad, key);
                            return 2;
                        }
                    };
                    continue;
                }
                "binary-files" | "include" | "exclude" | "exclude-dir" => {
                    let Some(v) = attached.map(str::to_owned).or_else(|| args.next()) else {
                        eprintln!("grep: option requires an argument -- '{}'", key);
                        return 2;
                    };
                    match key {
                        "include" => o.include.push(v),
                        "exclude" => o.exclude.push(v),
                        "exclude-dir" => o.exclude_dir.push(v),
                        _ => o.bin_mode = match v.as_str() {
                            "binary" => BinMode::Binary,
                            "text" => BinMode::Text,
                            "without-match" => BinMode::WithoutMatch,
                            _ => {
                                eprintln!("grep: unknown binary-files type '{}'", v);
                                return 2;
                            }
                        },
                    }
                    continue;
                }
                _ => {
                    eprintln!("grep: unrecognized option '{}'", arg);
                    return 2;
                }
            };
            if attached.is_some() && !"efmABC".contains(opt) {
                eprintln!("grep: option '--{}' doesn't allow an argument", key);
                return 2;
            }
            opt
        } else {
            &arg[1..]
        };
        while let Some(c) = opts.chars().next() {
            if c.is_ascii_digit() {
                let n = opts.bytes().take_while(u8::is_ascii_digit).count();
                context = opts[..n].parse().unwrap_or(0);
                o.has_context = true;
                opts = &opts[n..];
                continue;
            }
            opts = &opts[c.len_utf8()..];
            match c {
                'i' | 'y' => o.icase = true,
                'v' => o.invert = true,
                'n' => o.number = true,
                'c' => o.count = true,
                'l' | 'L' => { o.list = c == 'l'; o.list_non = !o.list; }
                'q' => o.quiet = true,
                's' => o.nomsg = true,
                'r' | 'R' => o.recursive = true,
                'o' => o.only = true,
                'w' => o.word = true,
                'x' => o.line = true,
                'H' | 'h' => o.with_name = Some(c == 'H'),
                'E' | 'F' | 'G' | 'P' => o.mode = c,
                'a' => o.bin_mode = BinMode::Text,
                'I' => o.bin_mode = BinMode::WithoutMatch,
                'b' => o.byte_offset = true,
                'U' => o.binary_raw = true,
                'u' => {}
                'Z' => o.null = true,
                'z' => o.zero = true,
                'e' | 'f' | 'm' | 'A' | 'B' | 'C' => {
                    let Some(v) = attached.or_else(|| (!opts.is_empty()).then_some(opts))
                        .map(str::to_owned).or_else(|| args.next()) else {
                        eprintln!("grep: option requires an argument -- '{}'", c);
                        return 2;
                    };
                    match c {
                        'e' => { patterns.push(v); explicit = true; }
                        'f' => {
                            explicit = true;
                            match std::fs::read_to_string(rp(&v)) {
                                Ok(t) => patterns.extend(t.lines().map(str::to_owned)),
                                Err(e) => {
                                    eprintln!("grep: {}: {}", v, crate::shell::io_err_text(&e));
                                    return 2;
                                }
                            }
                        }
                        'm' if v == "-1" => o.max = None,
                        _ => match v.parse::<usize>() {
                            Ok(n) => match c {
                                'm' => o.max = Some(n),
                                'A' => { after = Some(n); o.has_context = true; }
                                'B' => { before = Some(n); o.has_context = true; }
                                _ => { context = n; o.has_context = true; }
                            },
                            Err(_) => {
                                if c == 'm' { eprintln!("grep: invalid max count '{}'", v); }
                                else { eprintln!("grep: {}: invalid context length argument", v); }
                                return 2;
                            }
                        },
                    }
                    break;
                }
                _ => {
                    eprintln!("grep: invalid option -- '{}'", c);
                    eprintln!("Usage: grep [OPTION]... PATTERNS [FILE]...");
                    return 2;
                }
            }
        }
    }
    if !explicit {
        if files.is_empty() {
            eprintln!("Usage: grep [OPTION]... PATTERNS [FILE]...");
            return 2;
        }
        patterns.push(files.remove(0));
    }
    if o.max == Some(0) { return 1; }
    if o.invert && !o.line && !o.word && !o.list_non && patterns.len() == 1 && patterns[0].is_empty() {
        return 1;
    }
    if o.only || o.count || o.list || o.list_non || o.quiet {
        o.has_context = false;
    } else {
        o.before = before.unwrap_or(context);
        o.after = after.unwrap_or(context);
    }
    // An empty -f file means no patterns, not one empty pattern. A newline in
    // a command-line pattern separates alternatives, including empty ones.
    let mut src = String::new();
    if o.zero { src.push_str("(?s)"); }
    if o.icase { src.push_str("(?i)"); }
    if o.line { src.push_str("^(?:"); }
    if o.word { src.push_str(r"\b(?:"); }
    let multi = patterns.len() > 1 || patterns.first().is_some_and(|p| p.contains('\n'));
    let mut first = true;
    for p in patterns.iter().flat_map(|p| p.split('\n')) {
        if !first { src.push('|'); }
        first = false;
        if multi { src.push_str("(?:"); }
        match o.mode {
            'F' => src.push_str(&regex::escape(p)),
            'E' => src.push_str(&ere_to_rust(p)),
            'P' => src.push_str(p),
            _ => src.push_str(&ere_to_rust(&bre_to_ere(p))),
        }
        if multi { src.push(')'); }
    }
    if first { src.push_str(r"\b\B"); }
    if o.word { src.push_str(r")\b"); }
    if o.line { src.push_str(")$"); }
    let bytes_only = !o.icase && !o.word && (o.mode == 'F' || (src.is_ascii()
        && !src.contains('.') && !src.contains("[^") && !src.contains('\\') && !src.contains("[:")));
    let re = match GrepRegex::new(src, bytes_only) {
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
    let mut any_printed = false;
    let mut err = false;
    let mut targets: Vec<String> = vec![];
    if o.recursive {
        for f in files {
            if f != "-" && rp(&f).is_dir() {
                walk(&f, &o, &mut targets);
            } else {
                targets.push(f);
            }
        }
    } else {
        targets = files;
    }
    for f in targets {
        // r4: stream the input line by line instead of reading it all first, so
        // `producer | grep -q x` / `grep -m1` stop (and close the pipe) at the first match.
        let stdin = f == "-";
        let name = if stdin { "(standard input)" } else { &f };
        let file;
        let fd = if stdin {
            let Some(fd) = io.fds[0].as_deref() else { continue };
            fd
        } else {
            let p = rp(&f);
            if p.is_dir() {
                if !o.nomsg { eprintln!("grep: {}: Is a directory", f); }
                err = true;
                continue;
            }
            file = match std::fs::File::open(p) {
                Ok(fh) => fh,
                Err(e) => {
                    if !o.nomsg { eprintln!("grep: {}: {}", f, crate::shell::io_err_text(&e)); }
                    err = true;
                    continue;
                }
            };
            &file
        };
        let mut rd = std::io::BufReader::with_capacity(64 * 1024, fd);
        let res = grep_stream(&re, &mut rd, name, stdin, show_name, &o, &mut any_printed, &mut out);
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
    entries.sort_unstable_by(crate::applets::cmp_dir_entry);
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

enum LineAct {
    Continue,
    Break,
    Return(bool),
}

struct StreamState {
    binary: bool,
    count: usize,
    last_printed: Option<usize>,
    pending_after: usize,
    before: std::collections::VecDeque<(usize, u64, Vec<u8>)>,
    ln: usize,
    offset: u64,
    stop_at: Option<u64>,
}

impl StreamState {
    #[inline]
    #[allow(clippy::too_many_arguments)]
    fn feed_line(
        &mut self,
        raw: &[u8],
        nread: usize,
        ascii_hint: bool,
        re: &GrepRegex,
        name: &str,
        show_name: bool,
        o: &Opts,
        any_printed: &mut bool,
        out: &mut impl Write,
    ) -> Result<LineAct, ()> {
        let line_offset = self.offset;
        self.offset += nread as u64;
        let cur = self.ln;
        self.ln += 1;
        let line = if o.binary_raw || o.zero { raw } else { raw.strip_suffix(b"\r").unwrap_or(raw) };
        let is_match = re.is_match_ascii(line, ascii_hint) != o.invert;
        // -m with -A emits only non-selected trailing records, never the next match.
        if self.stop_at.is_some() && is_match { return Ok(LineAct::Break); }
        if is_match {
            self.count += 1;
            if o.quiet {
                return Ok(LineAct::Return(true));
            }
            if o.list || o.list_non { return Ok(LineAct::Break); }
            if o.max == Some(self.count) { self.stop_at = Some(self.offset); }
            if o.count {
                return Ok(if self.stop_at.is_some() { LineAct::Break } else { LineAct::Continue });
            }
            if self.binary {
                let _ = out.flush();
                eprintln!("grep: {}: binary file matches", name);
                return Ok(LineAct::Return(true));
            }
            if o.has_context {
                let start = cur.saturating_sub(o.before);
                let gap = match self.last_printed {
                    Some(lp) => lp + 1 < start,
                    None => *any_printed,
                };
                if gap {
                    writeln!(out, "--").map_err(|_| ())?;
                }
                for (c, off, l) in self.before.iter() {
                    if *c >= start && self.last_printed.is_none_or(|lp| *c > lp) {
                        print_line(out, name, show_name, o, c + 1, *off, l, '-', None).map_err(|_| ())?;
                        *any_printed = true;
                    }
                }
                self.before.clear();
            }
            if o.only && !o.invert {
                for m in re.find_iter(line) {
                    if m.as_bytes().is_empty() {
                        continue;
                    }
                    let r = print_line(out, name, show_name, o, cur + 1, line_offset + m.start() as u64, m.as_bytes(), ':', None);
                    r.map_err(|_| ())?;
                    *any_printed = true;
                }
            } else if !o.only {
                let hl = if o.color && !o.invert { Some(re) } else { None };
                print_line(out, name, show_name, o, cur + 1, line_offset, raw, ':', hl).map_err(|_| ())?;
                *any_printed = true;
            }
            self.last_printed = Some(cur);
            self.pending_after = o.after;
        } else if self.pending_after > 0 {
            print_line(out, name, show_name, o, cur + 1, line_offset, raw, '-', None).map_err(|_| ())?;
            *any_printed = true;
            self.last_printed = Some(cur);
            self.pending_after -= 1;
        } else if o.before > 0 {
            if self.before.len() == o.before {
                self.before.pop_front();
            }
            self.before.push_back((cur, line_offset, raw.to_vec()));
        }
        Ok(if self.stop_at.is_some() && self.pending_after == 0 { LineAct::Break } else { LineAct::Continue })
    }
}

/// Grep one input. Ok(matched) or Err(()) when writing hit a closed pipe.
#[allow(clippy::too_many_arguments)]
fn grep_stream(re: &GrepRegex, rd: &mut std::io::BufReader<&std::fs::File>, name: &str, stdin: bool, show_name: bool, o: &Opts, any_printed: &mut bool, out: &mut impl Write) -> Result<bool, ()> {
    let delim = if o.zero { 0 } else { b'\n' };
    let binary = !o.zero && o.bin_mode != BinMode::Text && rd.fill_buf().map(|b| b[..b.len().min(8192)].contains(&0)).unwrap_or(false);
    let sep = if o.null { "\0" } else { ":" };
    let mut state = StreamState {
        binary,
        count: 0,
        last_printed: None,
        pending_after: 0,
        before: std::collections::VecDeque::new(),
        ln: 0,
        offset: 0,
        stop_at: None,
    };
    let skip_scan = binary && o.bin_mode == BinMode::WithoutMatch;
    let fast_plain = !binary && !o.zero && !o.color && !o.only && !show_name && !o.number
        && !o.byte_offset && !o.has_context && !o.count && !o.list && !o.list_non
        && !o.quiet && o.max.is_none();
    let mut carry: Vec<u8> = Vec::new();
    let mut carry_ascii = true;
    if !skip_scan {
        loop {
            let avail = match rd.fill_buf() {
                Ok([]) => break,
                Ok(b) => b,
                Err(_) => break,
            };
            // Check ASCII once per 64 KiB buffer (skipped altogether for byte-only patterns).
            let chunk_ascii = re.bytes_only || avail.is_ascii();
            let mut pos = 0usize;
            let mut stop: Option<Result<bool, ()>> = None;
            while pos < avail.len() {
                if let Some(rel) = find_delim(&avail[pos..], delim) {
                    let end = pos + rel;
                    if fast_plain && carry.is_empty() {
                        let raw = &avail[pos..end];
                        let line = if o.binary_raw { raw } else { raw.strip_suffix(b"\r").unwrap_or(raw) };
                        if re.is_match_ascii(line, chunk_ascii) != o.invert {
                            state.count += 1;
                            if out.write_all(&avail[pos..=end]).is_err() {
                                stop = Some(Err(()));
                                break;
                            }
                            *any_printed = true;
                        }
                        pos = end + 1;
                        continue;
                    }
                    let act = if carry.is_empty() {
                        state.feed_line(&avail[pos..end], rel + 1, chunk_ascii, re, name, show_name, o, any_printed, out)
                    } else {
                        carry.extend_from_slice(&avail[pos..end]);
                        let nread = carry.len() + 1;
                        let asc = carry_ascii && chunk_ascii;
                        let act = state.feed_line(&carry, nread, asc, re, name, show_name, o, any_printed, out);
                        carry.clear();
                        carry_ascii = true;
                        act
                    };
                    pos = end + 1;
                    match act {
                        Ok(LineAct::Continue) => {}
                        Ok(LineAct::Break) => {
                            stop = Some(Ok(false));
                            break;
                        }
                        Ok(LineAct::Return(v)) => {
                            stop = Some(Ok(v));
                            break;
                        }
                        Err(()) => {
                            stop = Some(Err(()));
                            break;
                        }
                    }
                } else {
                    if carry.is_empty() {
                        carry_ascii = chunk_ascii;
                    } else {
                        carry_ascii &= chunk_ascii;
                    }
                    carry.extend_from_slice(&avail[pos..]);
                    pos = avail.len();
                }
            }
            rd.consume(pos);
            if let Some(res) = stop {
                match res {
                    Ok(true) => return Ok(true),
                    Ok(false) => break,
                    Err(()) => return Err(()),
                }
            }
        }
    }
    if !skip_scan && !carry.is_empty() {
        let nread = carry.len();
        match state.feed_line(&carry, nread, carry_ascii, re, name, show_name, o, any_printed, out) {
            Ok(LineAct::Return(v)) => return Ok(v),
            Err(()) => return Err(()),
            _ => {}
        }
    }
    if stdin {
        if let Some(end) = state.stop_at {
            // A regular stdin may be shared with the next command. Rewind both
            // buffered read-ahead and -A context; a pipe is not seekable.
            use std::io::{Seek, SeekFrom};
            let back = (state.offset - end) + rd.buffer().len() as u64;
            if back != 0 { let _ = rd.get_mut().seek(SeekFrom::Current(-(back as i64))); }
        }
    }
    let count = state.count;
    let r: std::io::Result<()> = (|| {
        if !o.quiet {
            if o.list || o.list_non {
                if o.list == (count > 0) {
                    write!(out, "{}{}", name, if o.null { "\0" } else { "\n" })?;
                }
            } else if o.count {
                if show_name { write!(out, "{}{}", name, sep)?; }
                writeln!(out, "{}", count)?;
            }
        }
        Ok(())
    })();
    if let Err(e) = r {
        if is_broken(&e) {
            return Err(());
        }
    }
    Ok(count > 0)
}

#[allow(clippy::too_many_arguments)]
fn print_line(
    out: &mut impl Write,
    name: &str,
    show_name: bool,
    o: &Opts,
    ln: usize,
    off: u64,
    line: &[u8],
    sepc: char,
    color_re: Option<&GrepRegex>,
) -> std::io::Result<()> {
    if show_name {
        write!(out, "{}{}", name, if o.null { '\0' } else { sepc })?;
    }
    if o.number { write!(out, "{}{}", ln, sepc)?; }
    if o.byte_offset { write!(out, "{}{}", off, sepc)?; }
    if let Some(re) = color_re {
        let mut last = 0usize;
        let body = if o.binary_raw || o.zero { line } else { line.strip_suffix(b"\r").unwrap_or(line) };
        for m in re.find_iter(body) {
            if m.start() == m.end() {
                continue;
            }
            out.write_all(&line[last..m.start()])?;
            out.write_all(b"\x1b[01;31m\x1b[K")?;
            out.write_all(&line[m.start()..m.end()])?;
            out.write_all(b"\x1b[m\x1b[K")?;
            last = m.end();
        }
        out.write_all(&line[last..])?;
    } else if o.only && o.color {
        out.write_all(b"\x1b[01;31m\x1b[K")?;
        out.write_all(line)?;
        out.write_all(b"\x1b[m\x1b[K")?;
    } else {
        out.write_all(line)?;
    }
    out.write_all(if o.zero { b"\0" } else { b"\n" })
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
