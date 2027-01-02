//! A self-written `diff` (r5): normal and unified (`-u`, `-U N`) output, `-q`, `--label`,
//! `-r` for directories, `-` for stdin, "\ No newline at end of file". Line diff with
//! linear-space bidirectional Myers (1986 §4b) + exact missing-line filter. Exit status
//! like GNU diff: 0 same, 1 different, 2 trouble.
use crate::shell::Io;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

const BINARY_PROBE: usize = 4096;
// Side-by-side output materializes the padding for each line.
const VALID_WIDTH: std::ops::RangeInclusive<usize> = 1..=1_048_576;

fn input_fd(p: &str) -> Option<usize> {
    if p == "-" { Some(0) } else { crate::shell::dev_std_fd(p) }
}

enum DiffRegex {
    Regular(regex::bytes::Regex),
    Backref(Box<super::sed::BackrefRegex>),
}

impl DiffRegex {
    fn is_match(&self, text: &[u8]) -> bool {
        match self {
            Self::Regular(re) => re.is_match(text),
            Self::Backref(re) => re.find_span_at(text, 0, false, false).ok().flatten().is_some(),
        }
    }
}

fn diff_bre(pat: &str, c_locale: bool) -> Result<DiffRegex, String> {
    let mut chars = pat.chars();
    let mut out = String::with_capacity(pat.len());
    while let Some(c) = chars.next() {
        if c == '\\' {
            if let Some(x) = chars.next() {
                if !x.is_ascii_alphabetic() || "wWsSbB".contains(x) { out.push(c); }
                out.push(x);
                continue;
            }
        }
        out.push(c);
    }
    let ere = super::grep::checked_bre_to_ere(&out)?;
    if super::sed::has_backref(&ere) {
        return super::sed::BackrefRegex::compile_ere(&ere, false, c_locale, false)
            .map(|re| DiffRegex::Backref(Box::new(re)));
    }
    let pattern = super::grep::ere_to_rust_locale(&ere, c_locale);
    regex::bytes::RegexBuilder::new(&super::grep::rewrite_raw_tunnel_in_regex(&pattern))
        .unicode(!c_locale).build().map(DiffRegex::Regular).map_err(|e| e.to_string())
}

#[inline(never)]
fn join_slash(a: &str, b: &str) -> String {
    let t = a.trim_end_matches('/');
    let mut s = String::with_capacity(t.len() + b.len() + 1);
    s.push_str(t);
    s.push('/');
    s.push_str(b);
    s
}

#[derive(Clone, Copy)]
enum DiffStyle {
    Normal,
    Unified(usize),
    Context(usize),
    Ed { forward: bool },
    Rcs,
    SideBySide,
    Formatted,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Spaces { Exact, ExpandTabs, TrimTrailing }

#[derive(Default)]
struct Formats {
    ifdef: Option<String>,
    old: Option<String>,
    new: Option<String>,
    unchanged: Option<String>,
    changed: Option<String>,
    old_group: Option<String>,
    new_group: Option<String>,
    unchanged_group: Option<String>,
}

struct Opts {
    formats: Formats,
    minimal: bool,
    horizon: usize,
    tabsize: usize,
    expand_tabs: bool,
    initial_tab: bool,
    color: bool,
    palette: [String; 4],
    suppress_blank_empty: bool,
    ignore_filename_case: bool,
    tz: Option<String>,
    c_locale: bool,
    style: DiffStyle,
    brief: bool,
    report_identical: bool,
    recursive: bool,
    no_dereference: bool,
    new_file: bool,
    unidirectional: bool,
    text: bool,
    strip_trailing_cr: bool,
    show_c_func: bool,
    show_func_re: Option<DiffRegex>,
    suppress_common: bool,
    left_column: bool,
    width: usize,
    labels: Vec<String>,
    excludes: Vec<crate::pattern::Pattern>,
    starting_file: Option<String>,
    raw_opts: Vec<String>,
    spaces: Spaces,
    ignore_ws_amount: bool,
    ignore_all_ws: bool,
    ignore_case: bool,
    ignore_blank: bool,
    ignore_re: Vec<DiffRegex>,
}

const LONG_OPTIONS: &[&str] = &[
    "--binary", "--brief", "--color", "--context", "--ed", "--exclude", "--exclude-from",
    "--expand-tabs", "--forward-ed", "--from-file", "--help", "--horizon-lines", "--ifdef", "--ignore-all-space",
    "--ignore-blank-lines", "--ignore-case", "--ignore-file-name-case", "--ignore-matching-lines",
    "--ignore-space-change", "--ignore-tab-expansion", "--ignore-trailing-space", "--initial-tab",
    "--label", "--left-column", "--line-format", "--minimal", "--new-file", "--no-dereference",
    "--no-ignore-file-name-case", "--normal", "--paginate", "--palette", "--rcs", "--recursive",
    "--report-identical-files", "--show-c-function", "--show-function-line", "--side-by-side",
    "--speed-large-files", "--starting-file", "--strip-trailing-cr", "--suppress-blank-empty",
    "--suppress-common-lines", "--tabsize", "--text", "--to-file", "--unidirectional-new-file",
    "--unified", "--version", "--width", "--old-group-format", "--new-group-format",
    "--changed-group-format", "--unchanged-group-format", "--new-line-format", "--old-line-format",
    "--unchanged-line-format",
];

#[inline(never)]
pub fn run(mut args: Vec<String>, io: &Io, cwd: PathBuf, c_locale: bool) -> i32 {
    let mut relative_to = None;
    let mut o = Opts {
        formats: Formats::default(),
        minimal: false,
        horizon: 0,
        tabsize: 8,
        expand_tabs: false,
        initial_tab: false,
        color: false,
        palette: ["1".into(), "36".into(), "31".into(), "32".into()],
        suppress_blank_empty: false,
        ignore_filename_case: false,
        tz: std::env::var("TZ").ok(),
        c_locale,
        style: DiffStyle::Normal,
        brief: false,
        report_identical: false,
        recursive: false,
        no_dereference: false,
        new_file: false,
        unidirectional: false,
        text: false,
        strip_trailing_cr: false,
        show_c_func: false,
        show_func_re: None,
        suppress_common: false,
        left_column: false,
        width: 130,
        labels: vec![],
        excludes: vec![],
        starting_file: None,
        raw_opts: vec![],
        spaces: Spaces::Exact,
        ignore_ws_amount: false,
        ignore_all_ws: false,
        ignore_case: false,
        ignore_blank: false,
        ignore_re: vec![],
    };
    let mut ignore_re_pats: Vec<String> = vec![];
    let mut implied_context = false;
    let mut show_func_pat: Option<String> = None;
    let mut max_ctx: Option<usize> = None;
    let mut set_ctx = |v: usize| -> usize {
        let m = max_ctx.map_or(v, |c| c.max(v));
        max_ctx = Some(m);
        m
    };
    let mut style_kind: Option<u8> = None; // 0=normal, 1=unified, 2=context, 3=ed, 4=side-by-side, 5=formatted, 6=RCS, 7=forward ed
    let mut set_style = |kind: u8| -> bool {
        if let Some(prev) = style_kind {
            if prev != kind {
                return false;
            }
        }
        style_kind = Some(kind);
        true
    };
    let mut files = vec![];
    let mut i = 0;
    while i < args.len() {
        if let std::borrow::Cow::Owned(full) = crate::fast::expand_option(&args[i], LONG_OPTIONS) {
            args[i] = full;
        }
        let a = &args[i];
        if a == "--" {
            files.extend(args[i + 1..].iter().cloned());
            break;
        }
        let (key, attached) = a.split_once('=').map_or((a.as_str(), None), |(k, v)| (k, Some(v)));
        if matches!(key, "--from-file" | "--to-file" | "--tabsize" | "--horizon-lines" | "--ifdef"
            | "--palette" | "--old-group-format" | "--new-group-format" | "--unchanged-group-format"
            | "--line-format" | "--new-line-format" | "--old-line-format" | "--unchanged-line-format" | "--changed-group-format") {
            o.raw_opts.push(a.clone());
            let value = if let Some(v) = attached { v } else {
                i += 1;
                let Some(v) = args.get(i) else { super::err_opt_arg(io, "diff", key); return 2 };
                o.raw_opts.push(v.clone());
                v.as_str()
            };
            match key {
                "--from-file" | "--to-file" => {
                    if relative_to.is_some() {
                        io.err("diff: conflicting --from-file and --to-file options\n");
                        return 2;
                    }
                    relative_to = Some((key == "--from-file", value.to_string()));
                }
                "--palette" => {
                    for entry in value.split(':') {
                        let Some((key, sgr)) = entry.split_once('=') else { continue };
                        let Some(i) = ["hd", "ln", "de", "ad"].iter().position(|&k| k == key) else { continue };
                        if sgr.bytes().all(|b| b.is_ascii_digit() || b == b';') {
                            o.palette[i] = sgr.to_string();
                        }
                    }
                }
                "--tabsize" | "--horizon-lines" => {
                    let tab = key == "--tabsize";
                    let Ok(n) = value.parse::<usize>() else {
                        io.errf(format_args!("diff: invalid {} '{}'\n", key, value));
                        return 2;
                    };
                    if tab && !VALID_WIDTH.contains(&n) {
                        io.errf(format_args!("diff: invalid tab size '{}'\n", value));
                        return 2;
                    }
                    if tab { o.tabsize = n; } else { o.horizon = n; }
                }
                _ => {
                    if !set_style(5) { io.err("diff: conflicting output style options\n"); return 2; }
                    o.style = DiffStyle::Formatted;
                    let slot = match key {
                        "--ifdef" => &mut o.formats.ifdef,
                        "--old-group-format" => &mut o.formats.old_group,
                        "--new-group-format" => &mut o.formats.new_group,
                        "--unchanged-group-format" => &mut o.formats.unchanged_group,
                        "--line-format" => {
                            o.formats.old = Some(value.to_string());
                            o.formats.new = Some(value.to_string());
                            &mut o.formats.unchanged
                        }
                        "--new-line-format" => &mut o.formats.new,
                        "--old-line-format" => &mut o.formats.old,
                        "--unchanged-line-format" => &mut o.formats.unchanged,
                        _ => &mut o.formats.changed,
                    };
                    *slot = Some(value.to_string());
                }
            }
        } else if matches!(a.as_str(), "--ignore-file-name-case" | "--no-ignore-file-name-case"
            | "--suppress-blank-empty" | "--binary")
        {
            match a.as_str() {
                "--suppress-blank-empty" => o.suppress_blank_empty = true,
                "--binary" => {}
                _ => o.ignore_filename_case = a == "--ignore-file-name-case",
            }
            o.raw_opts.push(a.clone());
        } else if key == "--color" {
            o.color = match attached.unwrap_or("always") {
                "always" => true,
                "never" => false,
                "auto" => {
                    use std::io::IsTerminal;
                    io.fds[1].as_deref().is_some_and(|f| f.is_terminal())
                }
                _ => { io.err("diff: invalid argument for '--color'\n"); return 2; }
            };
            o.raw_opts.push(a.clone());
        } else if matches!(a.as_str(), "--minimal" | "--expand-tabs" | "--initial-tab") {
            match a.as_str() {
                "--minimal" => o.minimal = true,
                "--expand-tabs" => o.expand_tabs = true,
                _ => o.initial_tab = true,
            }
            o.raw_opts.push(a.clone());
        } else if let Some(l) = a.strip_prefix("--label=") {
            o.labels.push(l.to_string());
            o.raw_opts.push(a.clone());
        } else if a == "--label" || a == "-L" {
            i += 1;
            let Some(v) = args.get(i) else {
                crate::applets::err_opt_arg(io, "diff", a);
                return 2;
            };
            o.labels.push(v.clone());
            o.raw_opts.push(a.clone());
            o.raw_opts.push(v.clone());
        } else if a == "--speed-large-files" {
            // The linear-space matcher already uses a large-input heuristic.
            o.raw_opts.push(a.clone());
        } else if a == "--rcs" {
            if !set_style(6) { io.err("diff: conflicting output style options\n"); return 2; }
            o.style = DiffStyle::Rcs;
            o.raw_opts.push(a.clone());
        } else if a == "--normal" {
            if !set_style(0) {
                io.err("diff: conflicting output style options\ndiff: Try 'diff --help' for more information.\n");
                return 2;
            }
            o.style = DiffStyle::Normal;
            o.raw_opts.push(a.clone());
        } else if a == "-u" || a == "--unified" {
            if !set_style(1) {
                io.err("diff: conflicting output style options\ndiff: Try 'diff --help' for more information.\n");
                return 2;
            }
            let v = set_ctx(3);
            o.style = DiffStyle::Unified(v);
            o.raw_opts.push(a.clone());
        } else if let Some(n) = a.strip_prefix("--unified=") {
            if !set_style(1) {
                io.err("diff: conflicting output style options\ndiff: Try 'diff --help' for more information.\n");
                return 2;
            }
            match n.parse::<usize>() {
                Ok(v) => { let v = set_ctx(v); o.style = DiffStyle::Unified(v); o.raw_opts.push(a.clone()); }
                Err(_) => {
                    io.errf(format_args!("diff: invalid context length '{}'\n", n));
                    return 2;
                }
            }
        } else if a == "-U" {
            if !set_style(1) {
                io.err("diff: conflicting output style options\ndiff: Try 'diff --help' for more information.\n");
                return 2;
            }
            i += 1;
            match args.get(i).map(|s| s.as_str()) {
                Some(n) => match n.parse::<usize>() {
                    Ok(v) => {
                        let v = set_ctx(v);
                        o.style = DiffStyle::Unified(v);
                        o.raw_opts.push(a.clone());
                        o.raw_opts.push(n.to_string());
                    }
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
            if !set_style(1) {
                io.err("diff: conflicting output style options\ndiff: Try 'diff --help' for more information.\n");
                return 2;
            }
            let n = &a[2..];
            match n.parse::<usize>() {
                Ok(v) => { let v = set_ctx(v); o.style = DiffStyle::Unified(v); o.raw_opts.push(a.clone()); }
                Err(_) => {
                    io.errf(format_args!("diff: invalid context length '{}'\n", n));
                    return 2;
                }
            }
        } else if a == "-c" || a == "--context" {
            if !set_style(2) {
                io.err("diff: conflicting output style options\ndiff: Try 'diff --help' for more information.\n");
                return 2;
            }
            let v = set_ctx(3);
            o.style = DiffStyle::Context(v);
            o.raw_opts.push(a.clone());
        } else if let Some(n) = a.strip_prefix("--context=") {
            if !set_style(2) {
                io.err("diff: conflicting output style options\ndiff: Try 'diff --help' for more information.\n");
                return 2;
            }
            match n.parse::<usize>() {
                Ok(v) => { let v = set_ctx(v); o.style = DiffStyle::Context(v); o.raw_opts.push(a.clone()); }
                Err(_) => {
                    io.errf(format_args!("diff: invalid context length '{}'\n", n));
                    return 2;
                }
            }
        } else if a == "-C" {
            if !set_style(2) {
                io.err("diff: conflicting output style options\ndiff: Try 'diff --help' for more information.\n");
                return 2;
            }
            i += 1;
            match args.get(i).map(|s| s.as_str()) {
                Some(n) => match n.parse::<usize>() {
                    Ok(v) => {
                        let v = set_ctx(v);
                        o.style = DiffStyle::Context(v);
                        o.raw_opts.push(a.clone());
                        o.raw_opts.push(n.to_string());
                    }
                    Err(_) => {
                        io.errf(format_args!("diff: invalid context length '{}'\n", n));
                        return 2;
                    }
                },
                None => {
                    io.err("diff: option requires an argument -- 'C'\n");
                    return 2;
                }
            }
        } else if a.starts_with("-C") && a.len() > 2 {
            if !set_style(2) {
                io.err("diff: conflicting output style options\ndiff: Try 'diff --help' for more information.\n");
                return 2;
            }
            let n = &a[2..];
            match n.parse::<usize>() {
                Ok(v) => { let v = set_ctx(v); o.style = DiffStyle::Context(v); o.raw_opts.push(a.clone()); }
                Err(_) => {
                    io.errf(format_args!("diff: invalid context length '{}'\n", n));
                    return 2;
                }
            }
        } else if let Some(pat) = a.strip_prefix("--ignore-matching-lines=") {
            ignore_re_pats.push(pat.to_string());
            o.raw_opts.push(a.clone());
        } else if a == "-I" || a == "--ignore-matching-lines" {
            i += 1;
            let Some(v) = args.get(i) else {
                crate::applets::err_opt_arg(io, "diff", a);
                return 2;
            };
            ignore_re_pats.push(v.clone());
            o.raw_opts.push(a.clone());
            o.raw_opts.push(v.clone());
        } else if a.starts_with("-I") && a.len() > 2 {
            ignore_re_pats.push(a[2..].to_string());
            o.raw_opts.push(a.clone());
        } else if a == "-q" || a == "--brief" {
            o.brief = true;
            o.raw_opts.push(a.clone());
        } else if a == "-s" || a == "--report-identical-files" {
            o.report_identical = true;
            o.raw_opts.push(a.clone());
        } else if a == "-r" || a == "--recursive" {
            o.recursive = true;
            o.raw_opts.push(a.clone());
        } else if a == "--no-dereference" {
            o.no_dereference = true;
            o.raw_opts.push(a.clone());
        } else if a == "--unidirectional-new-file" {
            o.unidirectional = true;
            o.raw_opts.push(a.clone());
        } else if a == "-N" || a == "--new-file" {
            o.new_file = true;
            o.raw_opts.push(a.clone());
        } else if a == "-a" || a == "--text" {
            o.text = true;
            o.raw_opts.push(a.clone());
        } else if a == "--strip-trailing-cr" {
            o.strip_trailing_cr = true;
            o.raw_opts.push(a.clone());
        } else if a == "-b" || a == "--ignore-space-change" {
            o.ignore_ws_amount = true;
            o.raw_opts.push(a.clone());
        } else if a == "-w" || a == "--ignore-all-space" {
            o.ignore_all_ws = true;
            o.raw_opts.push(a.clone());
        } else if a == "-i" || a == "--ignore-case" {
            o.ignore_case = true;
            o.raw_opts.push(a.clone());
        } else if a == "-B" || a == "--ignore-blank-lines" {
            o.ignore_blank = true;
            o.raw_opts.push(a.clone());
        } else if a == "-E" || a == "--ignore-tab-expansion" {
            o.spaces = o.spaces.max(Spaces::ExpandTabs);
            o.raw_opts.push(a.clone());
        } else if a == "-Z" || a == "--ignore-trailing-space" {
            o.spaces = o.spaces.max(Spaces::TrimTrailing);
            o.raw_opts.push(a.clone());
        } else if a == "-p" || a == "--show-c-function" {
            implied_context = true;
            o.show_c_func = true;
            show_func_pat = None;
            o.raw_opts.push(a.clone());
        } else if let Some(pat) = a.strip_prefix("--show-function-line=") {
            o.show_c_func = false;
            show_func_pat = Some(pat.to_string());
            o.raw_opts.push(a.clone());
        } else if a == "-F" || a == "--show-function-line" {
            i += 1;
            let Some(v) = args.get(i) else {
                crate::applets::err_opt_arg(io, "diff", a);
                return 2;
            };
            o.show_c_func = false;
            show_func_pat = Some(v.clone());
            o.raw_opts.push(a.clone());
            o.raw_opts.push(v.clone());
        } else if a.starts_with("-F") && a.len() > 2 {
            o.show_c_func = false;
            show_func_pat = Some(a[2..].to_string());
            o.raw_opts.push(a.clone());
        } else if a == "--suppress-common-lines" {
            o.suppress_common = true;
            o.raw_opts.push(a.clone());
        } else if a == "--left-column" {
            o.left_column = true;
            o.raw_opts.push(a.clone());
        } else if a == "--ed" || a == "--forward-ed" {
            let forward = a == "--forward-ed";
            if !set_style(if forward { 7 } else { 3 }) {
                io.err("diff: conflicting output style options\ndiff: Try 'diff --help' for more information.\n");
                return 2;
            }
            o.style = DiffStyle::Ed { forward };
            o.raw_opts.push(a.clone());
        } else if a == "-y" || a == "--side-by-side" {
            if !set_style(4) {
                io.err("diff: conflicting output style options\ndiff: Try 'diff --help' for more information.\n");
                return 2;
            }
            o.style = DiffStyle::SideBySide;
            o.raw_opts.push(a.clone());
        } else if let Some(n) = a.strip_prefix("--width=") {
            match n.parse::<usize>() {
                Ok(v) if VALID_WIDTH.contains(&v) => { o.width = v; o.raw_opts.push(a.clone()); }
                _ => {
                    io.errf(format_args!("diff: invalid width '{}'\n", n));
                    return 2;
                }
            }
        } else if a == "-W" || a == "--width" {
            i += 1;
            match args.get(i).map(|s| s.as_str()) {
                Some(n) => match n.parse::<usize>() {
                    Ok(v) if VALID_WIDTH.contains(&v) => {
                        o.width = v;
                        o.raw_opts.push(a.clone());
                        o.raw_opts.push(n.to_string());
                    }
                    _ => {
                        io.errf(format_args!("diff: invalid width '{}'\n", n));
                        return 2;
                    }
                },
                None => {
                    crate::applets::err_opt_arg(io, "diff", a);
                    return 2;
                }
            }
        } else if a.starts_with("-W") && a.len() > 2 {
            let n = &a[2..];
            match n.parse::<usize>() {
                Ok(v) if VALID_WIDTH.contains(&v) => { o.width = v; o.raw_opts.push(a.clone()); }
                _ => {
                    io.errf(format_args!("diff: invalid width '{}'\n", n));
                    return 2;
                }
            }
        } else if a == "--exclude-from" || a.starts_with("--exclude-from=") {
            o.raw_opts.push(a.clone());
            let path = if let Some(v) = a.strip_prefix("--exclude-from=") {
                v
            } else {
                i += 1;
                let Some(v) = args.get(i) else {
                    crate::applets::err_opt_arg(io, "diff", a);
                    return 2;
                };
                o.raw_opts.push(v.clone());
                v
            };
            if !load_excludes(&mut o, path, io, &cwd) { return 2; }
        } else if let Some(pat) = a.strip_prefix("--exclude=") {
            o.excludes.push(crate::pattern::compile_fnmatch(pat));
            o.raw_opts.push(a.clone());
        } else if a == "-x" || a == "--exclude" {
            i += 1;
            let Some(v) = args.get(i) else {
                crate::applets::err_opt_arg(io, "diff", a);
                return 2;
            };
            o.excludes.push(crate::pattern::compile_fnmatch(v));
            o.raw_opts.push(a.clone());
            o.raw_opts.push(v.clone());
        } else if a.starts_with("-x") && a.len() > 2 {
            o.excludes.push(crate::pattern::compile_fnmatch(&a[2..]));
            o.raw_opts.push(a.clone());
        } else if let Some(sf) = a.strip_prefix("--starting-file=") {
            o.starting_file = Some(sf.to_string());
            o.raw_opts.push(a.clone());
        } else if a == "-S" || a == "--starting-file" {
            i += 1;
            let Some(v) = args.get(i) else {
                crate::applets::err_opt_arg(io, "diff", a);
                return 2;
            };
            o.starting_file = Some(v.clone());
            o.raw_opts.push(a.clone());
            o.raw_opts.push(v.clone());
        } else if a.starts_with("-S") && a.len() > 2 {
            o.starting_file = Some(a[2..].to_string());
            o.raw_opts.push(a.clone());
        } else if a.starts_with('-') && a.len() > 1 && !a.starts_with("--") {
            let bs = a.as_bytes();
            let mut k = 1;
            let mut pushed_raw = false;
            while k < bs.len() {
                let c = bs[k] as char;
                match c {
                    'u' => {
                        if !set_style(1) {
                            io.err("diff: conflicting output style options\ndiff: Try 'diff --help' for more information.\n");
                            return 2;
                        }
                        let v = set_ctx(3);
                        o.style = DiffStyle::Unified(v);
                    }
                    'c' => {
                        if !set_style(2) {
                            io.err("diff: conflicting output style options\ndiff: Try 'diff --help' for more information.\n");
                            return 2;
                        }
                        let v = set_ctx(3);
                        o.style = DiffStyle::Context(v);
                    }
                    'e' | 'f' => {
                        let forward = c == 'f';
                        if !set_style(if forward { 7 } else { 3 }) {
                            io.err("diff: conflicting output style options\ndiff: Try 'diff --help' for more information.\n");
                            return 2;
                        }
                        o.style = DiffStyle::Ed { forward };
                    }
                    'y' => {
                        if !set_style(4) {
                            io.err("diff: conflicting output style options\ndiff: Try 'diff --help' for more information.\n");
                            return 2;
                        }
                        o.style = DiffStyle::SideBySide;
                    }
                    'q' => o.brief = true,
                    's' => o.report_identical = true,
                    'r' => o.recursive = true,
                    'N' => o.new_file = true,
                    'a' => o.text = true,
                    'w' => o.ignore_all_ws = true,
                    'b' => o.ignore_ws_amount = true,
                    'n' => {
                        if !set_style(6) { io.err("diff: conflicting output style options\n"); return 2; }
                        o.style = DiffStyle::Rcs;
                    }
                    'd' => o.minimal = true,
                    't' => o.expand_tabs = true,
                    'T' => o.initial_tab = true,
                    'i' => o.ignore_case = true,
                    'B' => o.ignore_blank = true,
                    'E' => o.spaces = o.spaces.max(Spaces::ExpandTabs),
                    'Z' => o.spaces = o.spaces.max(Spaces::TrimTrailing),
                    'p' => { implied_context = true; o.show_c_func = true; show_func_pat = None; }
                    'D' | 'U' | 'C' | 'L' | 'I' | 'F' | 'W' | 'x' | 'X' | 'S' => {
                        o.raw_opts.push(a.clone());
                        pushed_raw = true;
                        let val: String = if k + 1 < bs.len() {
                            a[k + 1..].to_string()
                        } else {
                            i += 1;
                            let Some(v) = args.get(i) else {
                                io.errf(format_args!("diff: option requires an argument -- '{}'\n", c));
                                return 2;
                            };
                            o.raw_opts.push(v.clone());
                            v.clone()
                        };
                        match c {
                            'U' => {
                                if !set_style(1) {
                                    io.err("diff: conflicting output style options\ndiff: Try 'diff --help' for more information.\n");
                                    return 2;
                                }
                                match val.parse::<usize>() {
                                    Ok(v) => { let v = set_ctx(v); o.style = DiffStyle::Unified(v); }
                                    Err(_) => { io.errf(format_args!("diff: invalid context length '{}'\n", val)); return 2; }
                                }
                            }
                            'C' => {
                                if !set_style(2) {
                                    io.err("diff: conflicting output style options\ndiff: Try 'diff --help' for more information.\n");
                                    return 2;
                                }
                                match val.parse::<usize>() {
                                    Ok(v) => { let v = set_ctx(v); o.style = DiffStyle::Context(v); }
                                    Err(_) => { io.errf(format_args!("diff: invalid context length '{}'\n", val)); return 2; }
                                }
                            }
                            'W' => match val.parse::<usize>() {
                                Ok(v) if VALID_WIDTH.contains(&v) => o.width = v,
                                _ => { io.errf(format_args!("diff: invalid width '{}'\n", val)); return 2; }
                            },
                            'D' => {
                                if !set_style(5) { io.err("diff: conflicting output style options\n"); return 2; }
                                o.style = DiffStyle::Formatted;
                                o.formats.ifdef = Some(val);
                            }
                            'L' => o.labels.push(val),
                            'I' => ignore_re_pats.push(val),
                            'F' => { o.show_c_func = false; show_func_pat = Some(val); }
                            'x' => o.excludes.push(crate::pattern::compile_fnmatch(&val)),
                            'X' => if !load_excludes(&mut o, &val, io, &cwd) { return 2; },
                            'S' => o.starting_file = Some(val),
                            _ => {}
                        }
                        break;
                    }
                    _ => {
                        crate::applets::err_unrec_opt(io, "diff", a);
                        return 2;
                    }
                }
                k += 1;
            }
            if !pushed_raw {
                o.raw_opts.push(a.clone());
            }
        } else if a.starts_with('-') && a != "-" {
            crate::applets::err_unrec_opt(io, "diff", a);
            return 2;
        } else {
            files.push(a.clone());
        }
        i += 1;
    }
    if implied_context && style_kind.is_none() { o.style = DiffStyle::Context(3); }
    for pat in &ignore_re_pats {
        match diff_bre(pat, c_locale) {
            Ok(re) => o.ignore_re.push(re),
            Err(e) => {
                io.errf(format_args!("diff: invalid regular expression '{}': {}\n", pat, e));
                return 2;
            }
        }
    }
    if let Some(ref pat) = show_func_pat {
        match diff_bre(pat, c_locale) {
            Ok(re) => o.show_func_re = Some(re),
            Err(e) => {
                io.errf(format_args!("diff: invalid regular expression '{}': {}\n", pat, e));
                return 2;
            }
        }
    }
    if o.labels.len() > 2 {
        io.err("diff: too many file label options\n");
        return 2;
    }
    if files.is_empty() || (relative_to.is_none() && files.len() != 2) {
        io.err(if files.len() < 2 { "diff: missing operand\n" } else { "diff: extra operand\n" });
        return 2;
    }
    let mut out: Vec<u8> = Vec::new();
    let st = if let Some((from, base)) = relative_to {
        files.iter().map(|path| {
            let (a, b) = if from { (base.as_str(), path.as_str()) } else { (path.as_str(), base.as_str()) };
            diff_paths(a, b, &o, io, &cwd, &mut out, true)
        }).max().unwrap_or(0)
    } else {
        diff_paths(&files[0], &files[1], &o, io, &cwd, &mut out, true)
    };
    if !out.is_empty() {
        let result = io.fds[1].as_deref().ok_or(std::io::ErrorKind::NotConnected.into())
            .and_then(|mut f| f.write_all(&out).and_then(|_| f.flush()));
        if let Err(e) = result {
            return super::output_error(io, "diff", &e, 2);
        }
    }
    st
}

// Decode only the generated filename fields. File contents are already raw bytes.
fn path_line(out: &mut Vec<u8>, line: &str) {
    out.extend_from_slice(&crate::shell::decode_raw_bytes(line));
    out.push(b'\n');
}

fn report(out: &mut Vec<u8>, o: &Opts, a: &str, b: &str, same: bool, binary: bool) {
    let a = o.labels.first().map_or(a, String::as_str);
    let b = o.labels.get(1).map_or(b, String::as_str);
    if same {
        path_line(out, &format!("Files {} and {} are identical", a, b));
    } else if binary {
        path_line(out, &format!("Binary files {} and {} differ", a, b));
    } else {
        path_line(out, &format!("Files {} and {} differ", a, b));
    }
}

// Compare the stored link text, including dangling and cyclic links. A
// non-link pair falls through to the normal file/directory comparison.
fn compare_links(a: &str, b: &str, pa: &Path, pb: &Path, o: &Opts) -> Option<(i32, String)> {
    if !o.no_dereference { return None; }
    let ma = pa.symlink_metadata();
    let mb = pb.symlink_metadata();
    if !ma.as_ref().is_ok_and(|m| m.is_symlink()) && !mb.as_ref().is_ok_and(|m| m.is_symlink()) {
        return None;
    }
    let error = |name: &str, e: std::io::Error| (2, format!("diff: {}: {}", name, crate::shell::io_err_text(&e)));
    let ma = match ma { Ok(m) => m, Err(e) => return Some(error(a, e)) };
    let mb = match mb { Ok(m) => m, Err(e) => return Some(error(b, e)) };
    if ma.is_symlink() != mb.is_symlink() {
        let kind = |m: &std::fs::Metadata| {
            if m.is_symlink() { "symbolic link" } else if m.is_dir() { "directory" }
            else if m.len() == 0 { "regular empty file" } else { "regular file" }
        };
        return Some((1, format!("File {} is a {} while file {} is a {}", a, kind(&ma), b, kind(&mb))));
    }
    let ta = match pa.read_link() { Ok(t) => t, Err(e) => return Some(error(a, e)) };
    let tb = match pb.read_link() { Ok(t) => t, Err(e) => return Some(error(b, e)) };
    Some(if ta.as_os_str() != tb.as_os_str() {
        (1, format!("Symbolic links {} and {} differ", a, b))
    } else if o.report_identical {
        (0, format!("Files {} and {} are identical", a, b))
    } else {
        (0, String::new())
    })
}

fn diff_paths(a: &str, b: &str, o: &Opts, io: &Io, cwd: &Path, out: &mut Vec<u8>, top: bool) -> i32 {
    let pa = crate::path::resolve(cwd, a);
    let pb = crate::path::resolve(cwd, b);
    let is_dir = |name: &str, path: &Path| {
        input_fd(name).is_none() && if o.no_dereference {
            path.symlink_metadata().is_ok_and(|m| m.is_dir())
        } else { path.is_dir() }
    };
    let (da, db) = (is_dir(a, &pa), is_dir(b, &pb));
    if da && db {
        return diff_dirs(a, b, &pa, &pb, o, io, cwd, out);
    }
    // Empty native paths are the same sentinel used for absent subtrees.
    let missing = |name: &str, path: &Path| input_fd(name).is_none()
        && path.symlink_metadata().is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound);
    if da && o.new_file && missing(b, &pb) {
        return diff_dirs(a, b, &pa, Path::new(""), o, io, cwd, out);
    }
    if db && (o.new_file || o.unidirectional) && missing(a, &pa) {
        return diff_dirs(a, b, Path::new(""), &pb, o, io, cwd, out);
    }
    // `diff file dir` compares with dir/file
    if (da && b == "-") || (db && a == "-") {
        io.err("diff: cannot compare '-' to a directory\n");
        return 2;
    }
    let (a, b) = if da && !db {
        let base = pb
            .file_name()
            .map(|s| crate::shell::encode_os_str(s, false))
            .unwrap_or_default();
        (join_slash(a, &base), b.to_string())
    } else if db && !da {
        let base = pa
            .file_name()
            .map(|s| crate::shell::encode_os_str(s, false))
            .unwrap_or_default();
        (a.to_string(), join_slash(b, &base))
    } else {
        (a.to_string(), b.to_string())
    };
    if o.no_dereference && input_fd(&a).is_none() && input_fd(&b).is_none() {
        let pa = if da { crate::path::resolve(cwd, &a) } else { pa };
        let pb = if db { crate::path::resolve(cwd, &b) } else { pb };
        if let Some((rc, line)) = compare_links(&a, &b, &pa, &pb, o) {
            if rc == 2 { io.errf(format_args!("{}\n", line)); }
            else if !line.is_empty() { path_line(out, &line); }
            return rc;
        }
    }
    let same_fd = input_fd(&a).is_some() && input_fd(&a) == input_fd(&b);
    if same_fd && (o.brief || !matches!(o.style, DiffStyle::SideBySide | DiffStyle::Formatted)) {
        if o.report_identical {
            report(out, o, &a, &b, true, false);
        }
        return 0;
    }
    // Streaming constant-memory fastpath for `diff -q` (files or one stdin `-`, with or without normalization).
    let has_norm = o.strip_trailing_cr
        || o.spaces != Spaces::Exact
        || o.ignore_ws_amount
        || o.ignore_all_ws
        || o.ignore_case
        || o.ignore_blank
        || !o.ignore_re.is_empty();
    if o.brief && o.ignore_re.is_empty() {
        let rc = brief_compare(&a, &b, o, io, cwd, has_norm);
        if rc == 1 {
            // GNU diff consumes redirected regular stdin even after an early
            // mismatch. A later read error takes precedence. Never drain a pipe.
            if let Some(fd) = input_fd(&a).or_else(|| input_fd(&b)) {
                if let Some(mut f) = io.get_fd(fd).map(AsRef::as_ref).filter(|f| crate::builtins::is_seekable_file(f)) {
                    if let Err(e) = std::io::copy(&mut f, &mut std::io::sink()) {
                        super::err_io(io, "diff", if input_fd(&a).is_some() { &a } else { &b }, &e);
                        return 2;
                    }
                }
            }
            report(out, o, &a, &b, false, false);
        } else if rc == 0 && o.report_identical {
            report(out, o, &a, &b, true, false);
        }
        return rc;
    }
    let (ta, a_missing) = match read_input(&a, io, cwd) {
        Ok(t) => (t, false),
        Err((true, _)) if o.new_file || o.unidirectional => (Vec::new(), true),
        Err((_, e)) => {
            io.errf(format_args!("diff: {}: {}\n", a, e));
            if let Err((_, e)) = open_brief_side(&b, false, io, cwd) {
                io.errf(format_args!("diff: {}: {}\n", b, e));
            }
            return 2;
        }
    };
    let other;
    let (tb, b_missing) = match if same_fd { Ok(None) } else { read_input(&b, io, cwd).map(Some) } {
        Ok(None) => (ta.as_slice(), false),
        Ok(Some(t)) => { other = t; (other.as_slice(), false) }
        Err((true, _)) if o.new_file && !a_missing => (&[][..], true),
        Err((_, e)) => {
            if a_missing {
                io.errf(format_args!("diff: {}: No such file or directory\n", a));
            }
            io.errf(format_args!("diff: {}: {}\n", b, e));
            return 2;
        }
    };
    let mut err = Vec::new();
    let rc = diff_data(&a, &b, &ta, tb, a_missing, b_missing, o, cwd, out, &mut err, top);
    if !err.is_empty() { io.err(&String::from_utf8_lossy(&err)); }
    rc
}

enum DirTask {
    Emit(i32, String),
    CompareFiles {
        sa: String,
        sb: String,
        pa: PathBuf,
        pb: PathBuf,
        size_a: Option<u64>,
        size_b: Option<u64>,
    },
}

fn read_dir_typed(p: &Path, no_dereference: bool) -> std::io::Result<Vec<(String, bool, Option<u64>)>> {
    let mut v = Vec::new();
    if p.as_os_str().is_empty() { return Ok(v); }
    for e in std::fs::read_dir(p)? {
        let e = e?;
        let name = crate::shell::encode_os_str(&e.file_name(), false);
        let ft = e.file_type()?;
        let (is_dir, len) = if ft.is_dir() {
            (true, None)
        } else if no_dereference && ft.is_symlink() {
            (false, None)
        } else if ft.is_file() {
            (false, e.metadata().ok().map(|m| m.len()))
        } else {
            let md = crate::path::win_verbatim_if_trailing(e.path()).metadata().ok();
            (md.as_ref().is_some_and(|m| m.is_dir()), md.filter(|m| m.is_file()).map(|m| m.len()))
        };
        v.push((name, is_dir, len));
    }
    v.sort_by(|x, y| x.0.cmp(&y.0));
    Ok(v)
}

type DirId = (u64, u64);

#[inline(never)]
fn collect_dir_tasks(
    a: &str, b: &str, pa: &Path, pb: &Path, o: &Opts, top_level: bool,
    tasks: &mut Vec<DirTask>, ancestors: &mut [Vec<DirId>; 2],
) {
    let mut read = |path: &Path, name: &str| read_dir_typed(path, o.no_dereference).map_err(|e| {
        tasks.push(DirTask::Emit(2, format!("diff: {}: {}", name, crate::shell::io_err_text(&e))));
    });
    let (Ok(mut ea), Ok(mut eb)) = (read(pa, a), read(pb, b)) else { return };
    if o.ignore_filename_case {
        ea.sort_by_cached_key(|e| e.0.to_lowercase());
        eb.sort_by_cached_key(|e| e.0.to_lowercase());
    }
    let mut ids = [None; 2];
    if o.recursive {
        for (i, (name, path)) in [(a, pa), (b, pb)].into_iter().enumerate() {
            if path.as_os_str().is_empty() { continue; }
            ids[i] = super::fs_ops::file_id_nlink(path, true).map(|(vol, index, _)| (vol, index));
            if ids[i].is_some_and(|id| ancestors[i].contains(&id)) {
                tasks.push(DirTask::Emit(2, format!("diff: {}: Recursive directory loop", name)));
                return;
            }
        }
        for (stack, id) in ancestors.iter_mut().zip(ids) {
            if let Some(id) = id { stack.push(id); }
        }
    }
    let (mut ia, mut ib) = (0usize, 0usize);
    let skip_start = |n: &str| -> bool {
        top_level && o.starting_file.as_deref().is_some_and(|sf| n < sf)
    };
    while ia < ea.len() || ib < eb.len() {
        let ord = match (ea.get(ia), eb.get(ib)) {
            (Some(xa), Some(xb)) if o.ignore_filename_case => xa.0.to_lowercase().cmp(&xb.0.to_lowercase()),
            (Some(xa), Some(xb)) => xa.0.cmp(&xb.0),
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (None, None) => break,
        };
        match ord {
            std::cmp::Ordering::Less => {
                let (ref n, is_dir, len) = ea[ia];
                ia += 1;
                if skip_start(n) || o.excludes.iter().any(|p| p.matches(n)) {
                    continue;
                }
                if o.new_file {
                    let sa = join_slash(a, n);
                    let sb = join_slash(b, n);
                    let sub = crate::path::win_verbatim_if_trailing(crate::path::join_raw(pa, n));
                    if o.no_dereference && sub.is_symlink() {
                        tasks.push(DirTask::Emit(2, format!("diff: {}: No such file or directory", sb)));
                    } else if is_dir {
                        if o.recursive {
                            collect_dir_tasks(&sa, &sb, &sub, Path::new(""), o, false, tasks, ancestors);
                        } else {
                            tasks.push(DirTask::Emit(0, format!("Common subdirectories: {} and {}", sa, sb)));
                        }
                    } else {
                        tasks.push(DirTask::CompareFiles { sa, sb, pa: sub, pb: PathBuf::new(), size_a: len, size_b: Some(0) });
                    }
                } else {
                    tasks.push(DirTask::Emit(1, format!("Only in {}: {}", a.trim_end_matches('/'), n)));
                }
            }
            std::cmp::Ordering::Greater => {
                let (ref n, is_dir, len) = eb[ib];
                ib += 1;
                if skip_start(n) || o.excludes.iter().any(|p| p.matches(n)) {
                    continue;
                }
                if o.new_file || o.unidirectional {
                    let sa = join_slash(a, n);
                    let sb = join_slash(b, n);
                    let sub = crate::path::win_verbatim_if_trailing(crate::path::join_raw(pb, n));
                    if o.no_dereference && sub.is_symlink() {
                        tasks.push(DirTask::Emit(2, format!("diff: {}: No such file or directory", sa)));
                    } else if is_dir {
                        if o.recursive {
                            collect_dir_tasks(&sa, &sb, Path::new(""), &sub, o, false, tasks, ancestors);
                        } else {
                            tasks.push(DirTask::Emit(0, format!("Common subdirectories: {} and {}", sa, sb)));
                        }
                    } else {
                        tasks.push(DirTask::CompareFiles { sa, sb, pa: PathBuf::new(), pb: sub, size_a: Some(0), size_b: len });
                    }
                } else {
                    tasks.push(DirTask::Emit(1, format!("Only in {}: {}", b.trim_end_matches('/'), n)));
                }
            }
            std::cmp::Ordering::Equal => {
                let (ref n, xa, la) = ea[ia];
                let (ref other, xb, lb) = eb[ib];
                ia += 1;
                ib += 1;
                if skip_start(n) || o.excludes.iter().any(|p| p.matches(n)) {
                    continue;
                }
                let sa = join_slash(a, n);
                let sb = join_slash(b, other);
                let sub_a = crate::path::win_verbatim_if_trailing(crate::path::join_raw(pa, n));
                let sub_b = crate::path::win_verbatim_if_trailing(crate::path::join_raw(pb, other));
                if let Some((rc, line)) = compare_links(&sa, &sb, &sub_a, &sub_b, o) {
                    if !line.is_empty() { tasks.push(DirTask::Emit(rc, line)); }
                } else if xa && xb {
                    if o.recursive {
                        collect_dir_tasks(&sa, &sb, &sub_a, &sub_b, o, false, tasks, ancestors);
                    } else {
                        tasks.push(DirTask::Emit(0, format!("Common subdirectories: {} and {}", sa, sb)));
                    }
                } else if xa != xb {
                    tasks.push(DirTask::Emit(
                        1,
                        format!(
                            "File {} is a {} while file {} is a {}",
                            sa,
                            if xa { "directory" } else if la == Some(0) { "regular empty file" } else { "regular file" },
                            sb,
                            if xb { "directory" } else if lb == Some(0) { "regular empty file" } else { "regular file" }
                        ),
                    ));
                } else {
                    tasks.push(DirTask::CompareFiles { sa, sb, pa: sub_a, pb: sub_b, size_a: la, size_b: lb });
                }
            }
        }
    }
    for (stack, id) in ancestors.iter_mut().zip(ids) {
        if id.is_some() { stack.pop(); }
    }
}

fn input_error(p: &Path, e: std::io::Error) -> (bool, String) {
    // Win32 opening a dangling directory junction as a file returns access denied.
    if cfg!(windows) && e.kind() == std::io::ErrorKind::PermissionDenied && p.is_symlink() && !p.exists() {
        return (false, "No such file or directory".into());
    }
    (e.kind() == std::io::ErrorKind::NotFound, crate::shell::io_err_text(&e))
}

fn open_disk_brief(p: &Path, new_file: bool) -> Result<Option<std::fs::File>, (bool, String)> {
    if p.as_os_str().is_empty() {
        return if new_file {
            Ok(None)
        } else {
            Err((true, "No such file or directory".to_string()))
        };
    }
    match std::fs::File::open(p) {
        Ok(f) => Ok(Some(f)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && new_file => Ok(None),
        Err(e) => Err(input_error(p, e)),
    }
}

#[inline(never)]
fn diff_file_pair_disk(
    a: &str,
    b: &str,
    pa: &Path,
    pb: &Path,
    size_a: Option<u64>,
    size_b: Option<u64>,
    o: &Opts,
    cwd: &Path,
    out: &mut Vec<u8>,
    err: &mut Vec<u8>,
    ba: &mut Vec<u8>,
    bb: &mut Vec<u8>,
) -> i32 {
    let has_norm = o.strip_trailing_cr
        || o.spaces != Spaces::Exact
        || o.ignore_ws_amount
        || o.ignore_all_ws
        || o.ignore_case
        || o.ignore_blank
        || !o.ignore_re.is_empty();
    if o.brief && !has_norm {
        if let (Some(la), Some(lb)) = (size_a, size_b) {
            // On Unix a zero st_size can describe a readable pseudo-file.
            // GNU diff opens such inputs, including an unreadable empty file.
            if la != lb && (!cfg!(unix) || (la != 0 && lb != 0)) {
                report(out, o, a, b, false, false);
                return 1;
            }
            #[cfg(not(unix))]
            if la == 0 {
                if o.report_identical {
                    report(out, o, a, b, true, false);
                }
                return 0;
            }
        }
        let (mut fa, a_miss) = match open_disk_brief(pa, o.new_file || o.unidirectional) {
            Ok(f) => (f, false),
            Err((_, e)) => {
                let _ = writeln!(err, "diff: {}: {}", a, e);
                return 2;
            }
        };
        let a_miss = fa.is_none() || a_miss;
        let mut fb = match open_disk_brief(pb, o.new_file && !a_miss) {
            Ok(f) => f,
            Err((_, e)) => {
                if a_miss {
                    let _ = writeln!(err, "diff: {}: No such file or directory", a);
                }
                let _ = writeln!(err, "diff: {}: {}", b, e);
                return 2;
            }
        };
        if size_a.is_none() || size_b.is_none() {
            if let (Some(ref f1), Some(ref f2)) = (&fa, &fb) {
                if let (Ok(m1), Ok(m2)) = (f1.metadata(), f2.metadata()) {
                    if m1.is_file() && m2.is_file() {
                        if m1.len() != m2.len() {
                            report(out, o, a, b, false, false);
                            return 1;
                        }
                        if m1.len() == 0 {
                            if o.report_identical {
                                report(out, o, a, b, true, false);
                            }
                            return 0;
                        }
                    }
                }
            }
        }
        let read_chunk = |opt: &mut Option<std::fs::File>, buf: &mut [u8]| -> Result<usize, std::io::Error> {
            let Some(f) = opt.as_mut() else { return Ok(0); };
            let mut got = 0;
            while got < buf.len() {
                match f.read(&mut buf[got..]) {
                    Ok(0) => break,
                    Ok(n) => got += n,
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(e) => return Err(e),
                }
            }
            Ok(got)
        };
        loop {
            let na = match read_chunk(&mut fa, ba) {
                Ok(n) => n,
                Err(e) => {
                    let _ = writeln!(err, "diff: {}: {}", a, crate::shell::io_err_text(&e));
                    return 2;
                }
            };
            let nb = match read_chunk(&mut fb, bb) {
                Ok(n) => n,
                Err(e) => {
                    let _ = writeln!(err, "diff: {}: {}", b, crate::shell::io_err_text(&e));
                    return 2;
                }
            };
            if na != nb || ba[..na] != bb[..nb] {
                report(out, o, a, b, false, false);
                return 1;
            }
            if na == 0 {
                if o.report_identical {
                    report(out, o, a, b, true, false);
                }
                return 0;
            }
        }
    }
    let read_disk = |p: &Path| -> Result<Vec<u8>, (bool, String)> {
        if p.as_os_str().is_empty() {
            return Err((true, "No such file or directory".to_string()));
        }
        std::fs::read(p).map_err(|e| input_error(p, e))
    };
    let (ta, a_missing) = match read_disk(pa) {
        Ok(t) => (t, false),
        Err((true, _)) if o.new_file || o.unidirectional => (Vec::new(), true),
        Err((_, e)) => {
            let _ = writeln!(err, "diff: {}: {}", a, e);
            return 2;
        }
    };
    let (tb, b_missing) = match read_disk(pb) {
        Ok(t) => (t, false),
        Err((true, _)) if o.new_file && !a_missing => (Vec::new(), true),
        Err((_, e)) => {
            if a_missing {
                let _ = writeln!(err, "diff: {}: No such file or directory", a);
            }
            let _ = writeln!(err, "diff: {}: {}", b, e);
            return 2;
        }
    };
    diff_data(a, b, &ta, &tb, a_missing, b_missing, o, cwd, out, err, false)
}

#[inline(never)]
fn diff_data(
    a: &str, b: &str, ta: &[u8], tb: &[u8], a_missing: bool, b_missing: bool,
    o: &Opts, cwd: &Path, out: &mut Vec<u8>, err: &mut Vec<u8>, top: bool,
) -> i32 {
    let label_a = o.labels.first().map_or(a, String::as_str);
    let label_b = o.labels.get(1).map_or(b, String::as_str);
    let is_bin = !o.text && (ta[..ta.len().min(BINARY_PROBE)].contains(&0) || tb[..tb.len().min(BINARY_PROBE)].contains(&0));
    let mut status = 0;
    if !is_bin && !o.brief && matches!(o.style, DiffStyle::Ed { .. }) {
        for (label, data) in [(label_a, ta), (label_b, tb)] {
            if !data.is_empty() && !data.ends_with(b"\n") {
                let _ = writeln!(err, "diff: {}: No newline at end of file\n", label);
                status = 2;
            }
        }
    }
    if ta == tb && (is_bin || !matches!(o.style, DiffStyle::SideBySide | DiffStyle::Formatted)) {
        if o.report_identical {
            report(out, o, a, b, true, false);
        }
        return status;
    }
    if is_bin {
        if o.brief {
            report(out, o, a, b, false, false);
        } else {
            report(out, o, a, b, false, true);
        }
        return 1;
    }
    let la = split_lines(ta, o.strip_trailing_cr);
    let lb = split_lines(tb, o.strip_trailing_cr);
    let (ids_a, ids_b, unique_cnt) = intern_lines(&la, &lb, o);
    if o.brief && o.ignore_re.is_empty() {
        let same = if !o.ignore_blank {
            ids_a == ids_b
        } else {
            let ws_blank = o.ignore_all_ws || o.ignore_ws_amount || o.spaces == Spaces::TrimTrailing;
            let mut ia = la.iter().enumerate().filter(|(_, l)| !is_blank_line(l.text, ws_blank)).map(|(i, _)| ids_a[i]);
            let mut ib = lb.iter().enumerate().filter(|(_, l)| !is_blank_line(l.text, ws_blank)).map(|(i, _)| ids_b[i]);
            ia.by_ref().eq(ib.by_ref())
        };
        if same {
            if o.report_identical {
                report(out, o, a, b, true, false);
            }
            return status;
        }
        report(out, o, a, b, false, false);
        return 1;
    }
    let script = myers_linear(&ids_a, &ids_b, unique_cnt, o.minimal, o.horizon);
    let ignored = compute_ignored_hunks(&script, &la, &lb, o);
    let has_diff = script.iter().enumerate().any(|(idx, e)| !matches!(e, Edit::Eq(..)) && !ignored[idx]);
    if !top && !o.brief && (has_diff || (matches!(o.style, DiffStyle::SideBySide) && !o.suppress_common)) {
        out.extend_from_slice(b"diff");
        for opt in &o.raw_opts {
            out.push(b' ');
            out.extend_from_slice(&crate::shell::decode_raw_bytes(&quote_option(opt)));
        }
        // Keep literal Unicode in the command line of UTF-8 unified patches.
        let literal_pua = !o.c_locale && matches!(o.style, DiffStyle::Unified(_));
        let _ = writeln!(out, " {} {}", quote_filename(label_a, literal_pua), quote_filename(label_b, literal_pua));
    }
    if matches!(o.style, DiffStyle::Formatted) && !o.brief {
        formatted(&script, &ignored, &la, &lb, o, out);
    }
    if !has_diff {
        if matches!(o.style, DiffStyle::SideBySide) && !o.brief && !o.suppress_common {
            status = status.max(side_by_side(&script, &ignored, &la, &lb, o, out, err));
        }
        if o.report_identical {
            report(out, o, a, b, true, false);
        }
        return status;
    }
    if o.brief {
        report(out, o, a, b, false, false);
        return 1;
    }
    match o.style {
        DiffStyle::Unified(ctx) => {
            write_u_header(out, b"--- ", o.labels.first().map(|s| s.as_str()), a, a_missing, cwd, o);
            write_u_header(out, b"+++ ", o.labels.get(1).map(|s| s.as_str()), b, b_missing, cwd, o);
            unified(&script, &ignored, &la, &lb, ctx, o, out);
        }
        DiffStyle::Context(ctx) => {
            write_u_header(out, b"*** ", o.labels.first().map(|s| s.as_str()), a, a_missing, cwd, o);
            write_u_header(out, b"--- ", o.labels.get(1).map(|s| s.as_str()), b, b_missing, cwd, o);
            context_diff(&script, &ignored, &la, &lb, ctx, o, out);
        }
        DiffStyle::Formatted => {}
        DiffStyle::Rcs => formatted(&script, &ignored, &la, &lb, o, out),
        DiffStyle::Ed { forward } => ed_diff(&script, &ignored, &lb, forward, o, out),
        DiffStyle::SideBySide => {
            status = status.max(side_by_side(&script, &ignored, &la, &lb, o, out, err));
        }
        DiffStyle::Normal => {
            normal(&script, &ignored, &la, &lb, o, out);
        }
    }
    status.max(1)
}

#[inline(never)]
fn diff_dirs(a: &str, b: &str, pa: &Path, pb: &Path, o: &Opts, io: &Io, cwd: &Path, out: &mut Vec<u8>) -> i32 {
    let mut tasks = Vec::new();
    collect_dir_tasks(a, b, pa, pb, o, true, &mut tasks, &mut Default::default());
    let cmp_indices: Vec<usize> = tasks
        .iter()
        .enumerate()
        .filter_map(|(idx, t)| matches!(t, DirTask::CompareFiles { .. }).then_some(idx))
        .collect();
    let mut st = 0;
    if cmp_indices.len() < 16 {
        let mut ba = vec![0u8; 64 * 1024];
        let mut bb = vec![0u8; 64 * 1024];
        let mut err = Vec::new();
        for task in tasks {
            match task {
                DirTask::Emit(rc, line) => {
                    st = st.max(rc);
                    if rc == 2 {
                        io.errf(format_args!("{}\n", line));
                    } else {
                        path_line(out, &line);
                    }
                }
                DirTask::CompareFiles { sa, sb, pa, pb, size_a, size_b } => {
                    err.clear();
                    let rc = diff_file_pair_disk(&sa, &sb, &pa, &pb, size_a, size_b, o, cwd, out, &mut err, &mut ba, &mut bb);
                    st = st.max(rc);
                    if !err.is_empty() {
                        io.err(&String::from_utf8_lossy(&err));
                    }
                }
            }
        }
        return st;
    }
    let n_threads = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4)
        .min(8)
        .min((cmp_indices.len() / 8).max(1));
    let next = std::sync::atomic::AtomicUsize::new(0);
    let tasks_ref = &tasks;
    let cmp_ref = &cmp_indices;
    let mut slots: Vec<Option<(i32, Vec<u8>, Vec<u8>)>> = vec![None; tasks.len()];
    let batches: Vec<Vec<(usize, i32, Vec<u8>, Vec<u8>)>> = std::thread::scope(|scope| {
        let mut handles = Vec::with_capacity(n_threads);
        for _ in 0..n_threads {
            handles.push(scope.spawn(|| {
                let mut ba = vec![0u8; 64 * 1024];
                let mut bb = vec![0u8; 64 * 1024];
                let mut local = Vec::new();
                loop {
                    let wi = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    if wi >= cmp_ref.len() {
                        break;
                    }
                    let tidx = cmp_ref[wi];
                    if let DirTask::CompareFiles { ref sa, ref sb, ref pa, ref pb, size_a, size_b } = tasks_ref[tidx] {
                        let mut lo = Vec::new();
                        let mut le = Vec::new();
                        let rc = diff_file_pair_disk(sa, sb, pa, pb, size_a, size_b, o, cwd, &mut lo, &mut le, &mut ba, &mut bb);
                        local.push((tidx, rc, lo, le));
                    }
                }
                local
            }));
        }
        handles.into_iter().map(|h| h.join().unwrap_or_default()).collect()
    });
    for batch in batches {
        for (tidx, rc, lo, le) in batch {
            slots[tidx] = Some((rc, lo, le));
        }
    }
    for (idx, task) in tasks.into_iter().enumerate() {
        match task {
            DirTask::Emit(rc, line) => {
                st = st.max(rc);
                if rc == 2 {
                    io.errf(format_args!("{}\n", line));
                } else {
                    path_line(out, &line);
                }
            }
            DirTask::CompareFiles { .. } => {
                if let Some((rc, lo, le)) = slots[idx].take() {
                    st = st.max(rc);
                    if !lo.is_empty() {
                        out.extend_from_slice(&lo);
                    }
                    if !le.is_empty() {
                        io.err(&String::from_utf8_lossy(&le));
                    }
                }
            }
        }
    }
    st
}

#[inline(never)]
fn quote_option(s: &str) -> String {
    if !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b"_+,-./:@%".contains(&b)) {
        s.to_string()
    } else {
        format!("'{}'", s.replace('\'', "'\\''"))
    }
}

fn quote_filename(s: &str, literal_pua: bool) -> String {
    if !s.bytes().any(|b| b <= b' ' || matches!(b, b'"' | b'\\' | 127)) && !crate::shell::has_raw_tunnel(s) {
        return s.to_string();
    }
    let mut quoted = String::from("\"");
    for chunk in crate::shell::decode_raw_bytes(s).utf8_chunks() {
        for ch in chunk.valid().chars() {
            match ch {
                '\n' => quoted.push_str("\\n"),
                '\r' => quoted.push_str("\\r"),
                '\t' => quoted.push_str("\\t"),
                '\\' | '"' => { quoted.push('\\'); quoted.push(ch); }
                c if c.is_ascii_control() => quoted.push_str(&format!("\\{:03o}", c as u8)),
                '\u{10ff7f}'..='\u{10ffff}' if !literal_pua || ch >= '\u{10fffe}' => {
                    for byte in ch.encode_utf8(&mut [0; 4]).bytes() {
                        quoted.push_str(&format!("\\{byte:03o}"));
                    }
                }
                _ => quoted.push(ch),
            }
        }
        for byte in chunk.invalid() { quoted.push_str(&format!("\\{:03o}", byte)); }
    }
    quoted.push('"');
    quoted
}

fn write_u_header(out: &mut Vec<u8>, pfx: &[u8], label: Option<&str>, p: &str, missing: bool, cwd: &Path, o: &Opts) {
    if o.color { let _ = write!(out, "\x1b[{}m", o.palette[0]); }
    out.extend_from_slice(pfx);
    if let Some(lbl) = label {
        out.extend_from_slice(&crate::shell::decode_raw_bytes(lbl));
    } else {
        out.extend_from_slice(quote_filename(p, false).as_bytes());
        let t = if missing {
            std::time::UNIX_EPOCH
        } else if input_fd(p).is_some() {
            std::time::SystemTime::now()
        } else {
            std::fs::metadata(crate::path::resolve(cwd, p)).and_then(|m| m.modified()).unwrap_or_else(|_| std::time::SystemTime::now())
        };
        let (secs, ns) = match t.duration_since(std::time::UNIX_EPOCH) {
            Ok(d) => (d.as_secs() as i64, d.subsec_nanos()),
            Err(e) => {
                let d = e.duration();
                (-(d.as_secs() as i64) - i64::from(d.subsec_nanos() != 0), (1_000_000_000 - d.subsec_nanos()) % 1_000_000_000)
            }
        };
        let (off, zone, _) = super::sys_ops::resolve_tz_at(o.tz.as_deref(), false, secs);
        let fmt = if matches!(o.style, DiffStyle::Context(_)) { "%a %b %e %T %Y" } else { "%F %T.%N %z" };
        let _ = write!(out, "\t{}", super::sys_ops::format_date(fmt, secs, ns, off, &zone));
    }
    end_line(out, o.color);
}

#[inline(never)]
fn open_brief_side(p: &str, new_file: bool, io: &Io, cwd: &Path) -> Result<Option<std::fs::File>, (bool, String)> {
    if let Some(fd) = input_fd(p) {
        return match io.get_fd(fd) {
            Some(f) => f.try_clone().map(Some).map_err(|e| (false, crate::shell::io_err_text(&e))),
            None => Err((false, "Bad file descriptor".into())),
        };
    }
    let path = crate::path::resolve(cwd, p);
    let p = path.as_path();
    match std::fs::File::open(p) {
        Ok(f) => Ok(Some(f)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && new_file => Ok(None),
        Err(e) => Err(input_error(p, e)),
    }
}

#[inline(never)]
fn brief_compare(a: &str, b: &str, o: &Opts, io: &Io, cwd: &Path, has_norm: bool) -> i32 {
    let (mut fa, a_miss) = match open_brief_side(a, o.new_file || o.unidirectional, io, cwd) {
        Ok(f) => { let miss = f.is_none() && input_fd(a).is_none(); (f, miss) }
        Err((_, e)) => {
            io.errf(format_args!("diff: {}: {}\n", a, e));
            if let Err((_, e)) = open_brief_side(b, false, io, cwd) {
                io.errf(format_args!("diff: {}: {}\n", b, e));
            }
            return 2;
        }
    };
    let mut fb = match open_brief_side(b, o.new_file && !a_miss, io, cwd) {
        Ok(f) => f,
        Err((_, e)) => {
            if a_miss {
                io.errf(format_args!("diff: {}: No such file or directory\n", a));
            }
            io.errf(format_args!("diff: {}: {}\n", b, e));
            return 2;
        }
    };
    if has_norm {
        return brief_norm_stream(a, b, o, io, fa, fb);
    }
    let read_chunk = |opt: &mut Option<std::fs::File>, buf: &mut [u8]| -> Result<usize, std::io::Error> {
        let Some(f) = opt.as_mut() else { return Ok(0); };
        let mut got = 0;
        while got < buf.len() {
            match f.read(&mut buf[got..]) {
                Ok(0) => break,
                Ok(n) => got += n,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            }
        }
        Ok(got)
    };
    let mut ba = vec![0u8; 64 * 1024];
    let mut bb = vec![0u8; 64 * 1024];
    loop {
        let na = match read_chunk(&mut fa, &mut ba) {
            Ok(n) => n,
            Err(e) => {
                io.errf(format_args!("diff: {}: {}\n", a, crate::shell::io_err_text(&e)));
                return 2;
            }
        };
        let nb = match read_chunk(&mut fb, &mut bb) {
            Ok(n) => n,
            Err(e) => {
                io.errf(format_args!("diff: {}: {}\n", b, crate::shell::io_err_text(&e)));
                return 2;
            }
        };
        if na != nb || ba[..na] != bb[..nb] {
            return 1;
        }
        if na == 0 {
            return 0;
        }
    }
}

/// Streaming constant-memory `diff -q` when line-normalization flags (`-i`/`-b`/`-w`/`-B`/`--strip-trailing-cr`) are active.
#[inline(never)]
fn brief_norm_stream(a: &str, b: &str, o: &Opts, io: &Io, fa: Option<std::fs::File>, fb: Option<std::fs::File>) -> i32 {
    use std::io::BufRead;
    let mut ra = fa.map(|f| std::io::BufReader::with_capacity(64 * 1024, f));
    let mut rb = fb.map(|f| std::io::BufReader::with_capacity(64 * 1024, f));
    if !o.text {
        let bin_a = ra.as_mut().and_then(|r| r.fill_buf().ok()).is_some_and(|s| memchr::memchr(0, &s[..s.len().min(BINARY_PROBE)]).is_some());
        let bin_b = rb.as_mut().and_then(|r| r.fill_buf().ok()).is_some_and(|s| memchr::memchr(0, &s[..s.len().min(BINARY_PROBE)]).is_some());
        if bin_a || bin_b {
            // Binary inputs ignore text normalization flags and compare raw bytes.
            let mut ba = vec![0u8; 64 * 1024];
            let mut bb = vec![0u8; 64 * 1024];
            let read_r = |opt: &mut Option<std::io::BufReader<std::fs::File>>, buf: &mut [u8]| -> Result<usize, std::io::Error> {
                let Some(r) = opt.as_mut() else { return Ok(0); };
                let mut got = 0;
                while got < buf.len() {
                    match r.read(&mut buf[got..]) {
                        Ok(0) => break,
                        Ok(n) => got += n,
                        Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                        Err(e) => return Err(e),
                    }
                }
                Ok(got)
            };
            loop {
                let na = match read_r(&mut ra, &mut ba) { Ok(n) => n, Err(e) => { io.errf(format_args!("diff: {}: {}\n", a, crate::shell::io_err_text(&e))); return 2; } };
                let nb = match read_r(&mut rb, &mut bb) { Ok(n) => n, Err(e) => { io.errf(format_args!("diff: {}: {}\n", b, crate::shell::io_err_text(&e))); return 2; } };
                if na != nb || ba[..na] != bb[..nb] {
                    return 1;
                }
                if na == 0 { return 0; }
            }
        }
    }
    let ws_blank = o.ignore_all_ws || o.ignore_ws_amount || o.spaces == Spaces::TrimTrailing;
    let transform = o.ignore_all_ws || o.ignore_ws_amount || o.spaces != Spaces::Exact || o.ignore_case;
    let next_line = |opt: &mut Option<std::io::BufReader<std::fs::File>>, raw: &mut Vec<u8>, norm: &mut Vec<u8>| -> Result<Option<bool>, std::io::Error> {
        let Some(r) = opt.as_mut() else { return Ok(None); };
        loop {
            raw.clear();
            let n = r.read_until(b'\n', raw)?;
            if n == 0 {
                return Ok(None);
            }
            let no_nl = if raw.last() == Some(&b'\n') {
                raw.pop();
                false
            } else {
                true
            };
            if !no_nl && o.strip_trailing_cr && raw.last() == Some(&b'\r') {
                raw.pop();
            }
            if o.ignore_blank && is_blank_line(raw, ws_blank) {
                continue;
            }
            if transform {
                normalize_into(raw, o, norm);
            }
            return Ok(Some(no_nl));
        }
    };
    let (mut raw_a, mut raw_b) = (Vec::with_capacity(256), Vec::with_capacity(256));
    let (mut norm_a, mut norm_b) = (Vec::with_capacity(256), Vec::with_capacity(256));
    loop {
        let la = match next_line(&mut ra, &mut raw_a, &mut norm_a) {
            Ok(v) => v,
            Err(e) => { io.errf(format_args!("diff: {}: {}\n", a, crate::shell::io_err_text(&e))); return 2; }
        };
        let lb = match next_line(&mut rb, &mut raw_b, &mut norm_b) {
            Ok(v) => v,
            Err(e) => { io.errf(format_args!("diff: {}: {}\n", b, crate::shell::io_err_text(&e))); return 2; }
        };
        match (la, lb) {
            (None, None) => return 0,
            (Some(na_nl), Some(nb_nl)) => {
                let sa = if transform { norm_a.as_slice() } else { raw_a.as_slice() };
                let sb = if transform { norm_b.as_slice() } else { raw_b.as_slice() };
                if (!ws_blank && na_nl != nb_nl) || sa != sb {
                    return 1;
                }
            }
            _ => return 1,
        }
    }
}

fn load_excludes(o: &mut Opts, path: &str, io: &Io, cwd: &Path) -> bool {
    match read_input(path, io, cwd) {
        Ok(input) => {
            let text = crate::shell::encode_raw_bytes(&input);
            o.excludes.extend(text.split_terminator('\n').map(|line| {
                let line = if cfg!(windows) { line.strip_suffix('\r').unwrap_or(line) } else { line };
                crate::pattern::compile_fnmatch(line)
            }));
            true
        }
        Err((_, msg)) => {
            io.errf(format_args!("diff: {}: {}\n", path, msg));
            false
        }
    }
}

fn read_input(p: &str, io: &Io, cwd: &Path) -> Result<Vec<u8>, (bool, String)> {
    if let Some(fd) = input_fd(p) {
        let mut v = vec![];
        let mut f = io.get_fd(fd).ok_or_else(|| (false, "Bad file descriptor".to_string()))?.as_ref();
        f.read_to_end(&mut v).map_err(|e| (false, crate::shell::io_err_text(&e)))?;
        return Ok(v);
    }
    let path = crate::path::resolve(cwd, p);
    std::fs::read(&path).map_err(|e| input_error(&path, e))
}

/// Raw byte lines without their "\n"; the last element records whether the file ended without newline.
struct Line<'a> {
    text: &'a [u8],
    no_nl: bool,
}

fn split_lines<'a>(b: &'a [u8], strip_cr: bool) -> Vec<Line<'a>> {
    let mut v: Vec<Line<'a>> = vec![];
    if b.is_empty() {
        return v;
    }
    let mut start = 0usize;
    for nl in memchr::memchr_iter(b'\n', b) {
        let mut s = &b[start..nl];
        if strip_cr {
            s = s.strip_suffix(b"\r").unwrap_or(s);
        }
        v.push(Line { text: s, no_nl: false });
        start = nl + 1;
    }
    if start < b.len() {
        v.push(Line { text: &b[start..], no_nl: true });
    }
    v
}

#[inline]
fn is_blank_line(s: &[u8], ws_blank: bool) -> bool {
    s.is_empty() || (ws_blank && s.iter().all(|c| matches!(c, b' ' | b'\t' | b'\r' | 0x0b | 0x0c)))
}

#[inline(never)]
fn compute_ignored_hunks(script: &[Edit], a: &[Line<'_>], b: &[Line<'_>], o: &Opts) -> Vec<bool> {
    let mut ign = vec![false; script.len()];
    if !o.ignore_blank && o.ignore_re.is_empty() {
        return ign;
    }
    let ws_blank = o.ignore_all_ws || o.ignore_ws_amount || o.spaces == Spaces::TrimTrailing;
    let line_ignorable = |text: &[u8]| -> bool {
        (o.ignore_blank && is_blank_line(text, ws_blank))
            || o.ignore_re.iter().any(|re| re.is_match(text))
    };
    let mut i = 0;
    while i < script.len() {
        if matches!(script[i], Edit::Eq(..)) {
            i += 1;
            continue;
        }
        let start = i;
        let mut all_ign = true;
        while i < script.len() && !matches!(script[i], Edit::Eq(..)) {
            match script[i] {
                Edit::Del(x) => {
                    if !line_ignorable(a[x].text) {
                        all_ign = false;
                    }
                }
                Edit::Ins(y) => {
                    if !line_ignorable(b[y].text) {
                        all_ign = false;
                    }
                }
                Edit::Eq(..) => {}
            }
            i += 1;
        }
        if all_ign {
            for slot in &mut ign[start..i] {
                *slot = true;
            }
        }
    }
    ign
}

#[inline]
fn hash_key(bytes: &[u8], no_nl: bool) -> u64 {
    let mut h: u64 = if no_nl { 0x9e3779b97f4a7c15 } else { 0xcbf29ce484222325 };
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h ^ (h >> 33)
}

#[inline]
fn is_diff_ws(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\r' | 0x0b | 0x0c)
}

#[inline]
fn eq_ignore_all_ws(a: &[u8], b: &[u8]) -> bool {
    let (mut i, mut j) = (0usize, 0usize);
    loop {
        while i < a.len() && is_diff_ws(a[i]) { i += 1; }
        while j < b.len() && is_diff_ws(b[j]) { j += 1; }
        if i == a.len() || j == b.len() {
            return i == a.len() && j == b.len();
        }
        if a[i] != b[j] {
            return false;
        }
        i += 1;
        j += 1;
    }
}

#[inline]
fn eq_ignore_ws_amount(a: &[u8], b: &[u8]) -> bool {
    let (mut aend, mut bend) = (a.len(), b.len());
    while aend > 0 && is_diff_ws(a[aend - 1]) { aend -= 1; }
    while bend > 0 && is_diff_ws(b[bend - 1]) { bend -= 1; }
    let (mut i, mut j) = (0usize, 0usize);
    while i < aend && j < bend {
        let aw = is_diff_ws(a[i]);
        let bw = is_diff_ws(b[j]);
        if aw != bw {
            return false;
        }
        if aw {
            while i < aend && is_diff_ws(a[i]) { i += 1; }
            while j < bend && is_diff_ws(b[j]) { j += 1; }
        } else {
            if a[i] != b[j] {
                return false;
            }
            i += 1;
            j += 1;
        }
    }
    i == aend && j == bend
}

fn normalize_into(text: &[u8], o: &Opts, dst: &mut Vec<u8>) {
    dst.clear();
    if o.ignore_all_ws {
        dst.reserve(text.len());
        let mut i = 0usize;
        while i < text.len() {
            while i < text.len() && is_diff_ws(text[i]) { i += 1; }
            let start = i;
            while i < text.len() && !is_diff_ws(text[i]) { i += 1; }
            if i > start {
                dst.extend_from_slice(&text[start..i]);
            }
        }
    } else if o.ignore_ws_amount {
        let mut end = text.len();
        while end > 0 && is_diff_ws(text[end - 1]) {
            end -= 1;
        }
        dst.reserve(end);
        let mut i = 0usize;
        while i < end {
            if is_diff_ws(text[i]) {
                dst.push(b' ');
                while i < end && is_diff_ws(text[i]) { i += 1; }
            } else {
                let start = i;
                while i < end && !is_diff_ws(text[i]) { i += 1; }
                dst.extend_from_slice(&text[start..i]);
            }
        }
    } else if o.spaces != Spaces::Exact {
        let mut end = text.len();
        if o.spaces == Spaces::TrimTrailing {
            while end > 0 && is_diff_ws(text[end - 1]) {
                end -= 1;
            }
        }
        if o.spaces == Spaces::ExpandTabs {
            expand_tabs(dst, &text[..end], o.tabsize);
        } else {
            dst.extend_from_slice(&text[..end]);
        }
    } else {
        dst.extend_from_slice(text);
    }
    if o.ignore_case {
        if o.c_locale || dst.is_ascii() {
            dst.make_ascii_lowercase();
        } else if let Ok(utf8) = std::str::from_utf8(dst) {
            let low = utf8.to_lowercase();
            dst.clear();
            dst.extend_from_slice(low.as_bytes());
        } else {
            dst.make_ascii_lowercase();
        }
    }
}

/// Intern normalized line keys from both files into dense `u32` IDs without per-line heap allocs.
#[inline(never)]
fn intern_lines(la: &[Line<'_>], lb: &[Line<'_>], o: &Opts) -> (Vec<u32>, Vec<u32>, usize) {
    let transform = o.ignore_all_ws || o.ignore_ws_amount || o.spaces != Spaces::Exact || o.ignore_case;
    let pure_icase = o.ignore_case && !o.ignore_all_ws && !o.ignore_ws_amount && o.spaces == Spaces::Exact;
    let pure_all_ws = o.ignore_all_ws && !o.ignore_case;
    let pure_ws_amt = o.ignore_ws_amount && !o.ignore_all_ws && !o.ignore_case;
    let cap = (la.len().max(lb.len()).saturating_mul(2)).max(16).next_power_of_two();
    let mut mask = cap - 1;
    let mut buckets = vec![u32::MAX; cap];
    // (hash, start, len, no_nl, side) -- when !transform, side=0 => la[start], side=1 => lb[start];
    // when transform, bytes live in `pool[start..start+len]` (side=2 => first seen in A, side=3 => only in B).
    let mut entries: Vec<(u64, usize, usize, bool, u8)> = Vec::with_capacity(la.len().min(1 << 20));
    let mut entry_first_a: Vec<u32> = if transform { Vec::with_capacity(la.len().min(1 << 20)) } else { Vec::new() };
    let pool_est = if transform && !la.is_empty() {
        let sample: usize = la.iter().take(64).map(|l| l.text.len()).sum();
        let avg = (sample / la.len().min(64)).max(8);
        la.len().saturating_mul(avg).min(32 << 20)
    } else {
        0
    };
    let mut pool: Vec<u8> = Vec::with_capacity(pool_est);
    let mut scratch: Vec<u8> = Vec::new();
    let mut ids_a = Vec::with_capacity(la.len());
    let mut ids_b = Vec::with_capacity(lb.len());
    let rehash = |buckets: &mut Vec<u32>, mask: &mut usize, entries: &[(u64, usize, usize, bool, u8)]| {
        let new_cap = buckets.len() * 2;
        *mask = new_cap - 1;
        *buckets = vec![u32::MAX; new_cap];
        for (id, &(eh, _, _, _, _)) in entries.iter().enumerate() {
            let mut s = (eh as usize) & *mask;
            while buckets[s] != u32::MAX {
                s = (s + 1) & *mask;
            }
            buckets[s] = id as u32;
        }
    };

    // Intern side A first; when interning side B, check the aligned line in A (tracking any
    // insertion/deletion offset) to skip hashing and L3 hash probes on identical lines (returns
    // the exact same interned ID).
    // -b, -w and -Z ignore a missing newline for comparison only.
    let check_nl = !(o.ignore_all_ws || o.ignore_ws_amount || o.spaces == Spaces::TrimTrailing || matches!(o.style, DiffStyle::Ed { .. }));
    for (idx, l) in la.iter().enumerate() {
        let no_nl = check_nl && l.no_nl;
        let bytes: &[u8] = if transform {
            normalize_into(l.text, o, &mut scratch);
            &scratch
        } else {
            l.text
        };
        let h = hash_key(bytes, no_nl);
        let mut slot = (h as usize) & mask;
        loop {
            let cur = buckets[slot];
            if cur == u32::MAX {
                let id = entries.len() as u32;
                if transform {
                    let start = pool.len();
                    pool.extend_from_slice(bytes);
                    entries.push((h, start, bytes.len(), no_nl, 2));
                    entry_first_a.push(idx as u32);
                } else {
                    entries.push((h, idx, 0, no_nl, 0));
                }
                buckets[slot] = id;
                ids_a.push(id);
                if entries.len() * 3 >= buckets.len() * 2 {
                    rehash(&mut buckets, &mut mask, &entries);
                }
                break;
            }
            let (eh, es, el, eno, eside) = entries[cur as usize];
            if eh == h && eno == no_nl {
                let existing: &[u8] = if eside == 0 { la[es].text } else { &pool[es..es + el] };
                if existing == bytes {
                    ids_a.push(cur);
                    break;
                }
            }
            slot = (slot + 1) & mask;
        }
    }
    let mut shift: isize = 0;
    for (idx, l) in lb.iter().enumerate() {
        let no_nl = check_nl && l.no_nl;
        let ai = idx as isize + shift;
        let aligned_a = if ai >= 0 && (ai as usize) < la.len() { Some(ai as usize) } else { None };
        if let Some(aidx) = aligned_a {
            let al = &la[aidx];
            if !check_nl || al.no_nl == no_nl {
                if al.text == l.text {
                    ids_b.push(ids_a[aidx]);
                    continue;
                }
                if pure_icase && al.text.len() == l.text.len() && al.text.is_ascii() && l.text.is_ascii() && al.text.eq_ignore_ascii_case(l.text) {
                    ids_b.push(ids_a[aidx]);
                    continue;
                }
                if pure_all_ws && eq_ignore_all_ws(al.text, l.text) {
                    ids_b.push(ids_a[aidx]);
                    continue;
                }
                if pure_ws_amt && eq_ignore_ws_amount(al.text, l.text) {
                    ids_b.push(ids_a[aidx]);
                    continue;
                }
            }
        }
        let bytes: &[u8] = if transform {
            normalize_into(l.text, o, &mut scratch);
            if let Some(aidx) = aligned_a {
                let aid = ids_a[aidx];
                let (_, es, el, eno, _) = entries[aid as usize];
                if eno == no_nl && &pool[es..es + el] == scratch.as_slice() {
                    ids_b.push(aid);
                    continue;
                }
            }
            &scratch
        } else {
            l.text
        };
        let h = hash_key(bytes, no_nl);
        let mut slot = (h as usize) & mask;
        loop {
            let cur = buckets[slot];
            if cur == u32::MAX {
                let id = entries.len() as u32;
                if transform {
                    let start = pool.len();
                    pool.extend_from_slice(bytes);
                    entries.push((h, start, bytes.len(), no_nl, 3));
                    entry_first_a.push(u32::MAX);
                } else {
                    entries.push((h, idx, 0, no_nl, 1));
                }
                buckets[slot] = id;
                ids_b.push(id);
                if entries.len() * 3 >= buckets.len() * 2 {
                    rehash(&mut buckets, &mut mask, &entries);
                }
                break;
            }
            let (eh, es, el, eno, eside) = entries[cur as usize];
            if eh == h && eno == no_nl {
                let existing: &[u8] = match eside {
                    0 => la[es].text,
                    1 => lb[es].text,
                    _ => &pool[es..es + el],
                };
                if existing == bytes {
                    ids_b.push(cur);
                    if !transform && eside == 0 {
                        shift = es as isize - idx as isize;
                    } else if transform && eside == 2 {
                        let fa = entry_first_a[cur as usize];
                        if fa != u32::MAX {
                            shift = fa as isize - idx as isize;
                        }
                    }
                    break;
                }
            }
            slot = (slot + 1) & mask;
        }
    }
    (ids_a, ids_b, entries.len())
}

#[derive(Clone, Copy, Debug)]
enum Edit {
    Eq(usize, usize),
    Del(usize),
    Ins(usize),
}

/// Eugene Myers (1986 §4b) linear-space bidirectional divide-and-conquer middle-snake search.
/// Requires `a.len() > 0 && b.len() > 0 && a[0] != b[0] && a[n-1] != b[m-1]`.
/// Returns `(left_a, left_b, snake_a0, snake_b0, snake_len, right_a, right_b)`.
#[inline(never)]
fn find_middle_snake(
    a: &[u32],
    b: &[u32],
    vf: &mut [isize],
    vb: &mut [isize],
    minimal: bool,
) -> (usize, usize, usize, usize, usize, usize, usize) {
    let n = a.len() as isize;
    let m = b.len() as isize;
    let delta = n - m;
    let odd = (delta & 1) != 0;
    let max_d = (n + m + 1) / 2;
    // GNU diffutils too_expensive heuristic: stays exact optimal Myers for all edits with
    // d < max(256, sqrt(n+m)), and bounds worst-case pathological inputs (reversals/repeats)
    // to O((N+M) * sqrt(N+M)) instead of quadratic O((N+M)^2).
    let too_expensive = (((n + m) as f64).sqrt() as isize).max(256);
    let off = max_d + 1;
    vf[off as usize] = 0;
    vb[off as usize] = 0;

    for d in 1..=max_d {
        // Forward step d (scan k descending to match GNU diff preference: deletions before insertions)
        let mut k = d;
        while k >= -d {
            let can_down = k < d && vf[(off + k + 1) as usize] >= 0 && (vf[(off + k + 1) as usize] - k) <= m;
            let can_right = k > -d && vf[(off + k - 1) as usize] >= 0 && vf[(off + k - 1) as usize] < n;
            if !can_down && !can_right {
                vf[(off + k) as usize] = -1;
                k -= 2;
                continue;
            }
            let (prev_x, mut x) = if !can_right || (can_down && vf[(off + k - 1) as usize] < vf[(off + k + 1) as usize]) {
                let px = vf[(off + k + 1) as usize];
                (px, px)
            } else {
                let px = vf[(off + k - 1) as usize];
                (px, px + 1)
            };
            let prev_y = if x == prev_x { prev_x - (k + 1) } else { prev_x - (k - 1) };
            let start_x = x;
            let start_y = x - k;
            let mut y = start_y;
            while x < n && y < m && a[x as usize] == b[y as usize] {
                x += 1;
                y += 1;
            }
            vf[(off + k) as usize] = x;
            if odd {
                let kb = delta - k;
                if kb >= -(d - 1) && kb <= (d - 1) {
                    let bx = vb[(off + kb) as usize];
                    if bx >= 0 && x + bx >= n {
                        return (
                            prev_x as usize,
                            prev_y as usize,
                            start_x as usize,
                            start_y as usize,
                            (x - start_x) as usize,
                            x as usize,
                            y as usize,
                        );
                    }
                }
            }
            k -= 2;
        }

        // Backward step d
        let mut kb = -d;
        while kb <= d {
            let can_up = kb < d && vb[(off + kb + 1) as usize] >= 0 && (vb[(off + kb + 1) as usize] - kb) <= m;
            let can_left = kb > -d && vb[(off + kb - 1) as usize] >= 0 && vb[(off + kb - 1) as usize] < n;
            if !can_up && !can_left {
                vb[(off + kb) as usize] = -1;
                kb += 2;
                continue;
            }
            let (prev_bx, mut bx) = if !can_left || (can_up && vb[(off + kb - 1) as usize] < vb[(off + kb + 1) as usize]) {
                let px = vb[(off + kb + 1) as usize];
                (px, px)
            } else {
                let px = vb[(off + kb - 1) as usize];
                (px, px + 1)
            };
            let prev_by = if bx == prev_bx { prev_bx - (kb + 1) } else { prev_bx - (kb - 1) };
            let start_bx = bx;
            let start_by = bx - kb;
            let mut by = start_by;
            while bx < n && by < m && a[(n - 1 - bx) as usize] == b[(m - 1 - by) as usize] {
                bx += 1;
                by += 1;
            }
            vb[(off + kb) as usize] = bx;
            if !odd {
                let kf = delta - kb;
                if kf >= -d && kf <= d {
                    let fx = vf[(off + kf) as usize];
                    if fx >= 0 && fx + bx >= n {
                        let sx = (n - bx) as usize;
                        let sy = (m - by) as usize;
                        let slen = (bx - start_bx) as usize;
                        let after_x = (n - prev_bx) as usize;
                        let after_y = (m - prev_by) as usize;
                        return (sx, sy, sx, sy, slen, after_x, after_y);
                    }
                }
            }
            kb += 2;
        }

        if !minimal && d >= too_expensive && d < max_d {
            // Heuristic cutoff: split at the furthest-progress frontier point (maximizing x + y).
            let mut best_f_sum = -1isize;
            let mut best_fx = 0isize;
            let mut best_fy = 0isize;
            let mut k = d;
            while k >= -d {
                let x = vf[(off + k) as usize];
                if x >= 0 && x <= n {
                    let y = x - k;
                    if y >= 0 && y <= m && x + y > 0 && x + y < n + m && x + y > best_f_sum {
                        best_f_sum = x + y;
                        best_fx = x;
                        best_fy = y;
                    }
                }
                k -= 2;
            }
            let mut best_b_sum = -1isize;
            let mut best_bx = 0isize;
            let mut best_by = 0isize;
            let mut kb2 = d;
            while kb2 >= -d {
                let bx = vb[(off + kb2) as usize];
                if bx >= 0 && bx <= n {
                    let by = bx - kb2;
                    if by >= 0 && by <= m && bx + by > 0 && bx + by < n + m && bx + by > best_b_sum {
                        best_b_sum = bx + by;
                        best_bx = bx;
                        best_by = by;
                    }
                }
                kb2 -= 2;
            }
            if best_f_sum >= best_b_sum && best_f_sum > 0 {
                let (sx, sy) = (best_fx as usize, best_fy as usize);
                return (sx, sy, sx, sy, 0, sx, sy);
            }
            if best_b_sum > 0 {
                let (sx, sy) = ((n - best_bx) as usize, (m - best_by) as usize);
                return (sx, sy, sx, sy, 0, sx, sy);
            }
        }
    }
    (0, 0, 0, 0, 0, a.len(), b.len())
}

#[inline(never)]
fn lcs_rec(
    mut a: &[u32],
    mut b: &[u32],
    mut a_off: usize,
    mut b_off: usize,
    vf: &mut [isize],
    vb: &mut [isize],
    minimal: bool,
    matches: &mut Vec<(usize, usize)>,
) {
    // Iterative tail loop on the right subproblem keeps recursion depth bounded even on huge cuts.
    let mut deferred_sufs: Vec<(usize, usize, usize)> = Vec::new();
    loop {
        let mut pre = 0usize;
        let lim = a.len().min(b.len());
        while pre < lim && a[pre] == b[pre] {
            matches.push((a_off + pre, b_off + pre));
            pre += 1;
        }
        a = &a[pre..];
        b = &b[pre..];
        a_off += pre;
        b_off += pre;
        if a.is_empty() || b.is_empty() {
            break;
        }
        let mut suf = 0usize;
        let lim2 = a.len().min(b.len());
        while suf < lim2 && a[a.len() - 1 - suf] == b[b.len() - 1 - suf] {
            suf += 1;
        }
        let an = a.len() - suf;
        let bn = b.len() - suf;
        if suf > 0 {
            deferred_sufs.push((a_off + an, b_off + bn, suf));
        }
        if an == 0 || bn == 0 {
            break;
        }
        let a_mid = &a[..an];
        let b_mid = &b[..bn];
        let (la, lb, sx, sy, slen, ra, rb) = find_middle_snake(a_mid, b_mid, vf, vb, minimal);
        if la > 0 && lb > 0 {
            lcs_rec(&a_mid[..la], &b_mid[..lb], a_off, b_off, vf, vb, minimal, matches);
        }
        for t in 0..slen {
            matches.push((a_off + sx + t, b_off + sy + t));
        }
        if ra < an && rb < bn {
            a = &a_mid[ra..];
            b = &b_mid[rb..];
            a_off += ra;
            b_off += rb;
            continue;
        }
        break;
    }
    for (sa, sb, suf) in deferred_sufs.into_iter().rev() {
        for t in 0..suf {
            matches.push((sa + t, sb + t));
        }
    }
}

/// Exact linear-space diff using prefix/suffix trim, missing-line elimination, and Myers §4b.
#[inline(never)]
fn myers_linear(a: &[u32], b: &[u32], unique_cnt: usize, minimal: bool, horizon: usize) -> Vec<Edit> {
    let mut pre = 0usize;
    while pre < a.len() && pre < b.len() && a[pre] == b[pre] {
        pre += 1;
    }
    let mut suf = 0usize;
    while suf < a.len() - pre && suf < b.len() - pre && a[a.len() - 1 - suf] == b[b.len() - 1 - suf] {
        suf += 1;
    }
    pre = pre.saturating_sub(horizon);
    suf = suf.saturating_sub(horizon);
    let a2 = &a[pre..a.len() - suf];
    let b2 = &b[pre..b.len() - suf];

    // Exact missing-line filter: lines whose ID never occurs on the opposite side cannot match.
    let mut flags = vec![0u8; unique_cnt];
    for &id in a2 {
        flags[id as usize] |= 1;
    }
    for &id in b2 {
        flags[id as usize] |= 2;
    }
    let mut fa_ids: Vec<u32> = Vec::new();
    let mut fa_pos: Vec<usize> = Vec::new();
    for (i, &id) in a2.iter().enumerate() {
        if flags[id as usize] == 3 {
            fa_ids.push(id);
            fa_pos.push(pre + i);
        }
    }
    let mut fb_ids: Vec<u32> = Vec::new();
    let mut fb_pos: Vec<usize> = Vec::new();
    for (j, &id) in b2.iter().enumerate() {
        if flags[id as usize] == 3 {
            fb_ids.push(id);
            fb_pos.push(pre + j);
        }
    }
    drop(flags);

    let mut matches: Vec<(usize, usize)> = Vec::new();
    if !fa_ids.is_empty() && !fb_ids.is_empty() {
        // Trim common prefix/suffix of filtered sequences before sizing vf/vb so
        // mostly-in-place edits skip allocating megabytes of frontier buffers.
        let mut fpre = 0usize;
        let flim = fa_ids.len().min(fb_ids.len());
        while fpre < flim && fa_ids[fpre] == fb_ids[fpre] {
            matches.push((fpre, fpre));
            fpre += 1;
        }
        let mut fsuf = 0usize;
        let flim2 = (fa_ids.len() - fpre).min(fb_ids.len() - fpre);
        while fsuf < flim2 && fa_ids[fa_ids.len() - 1 - fsuf] == fb_ids[fb_ids.len() - 1 - fsuf] {
            fsuf += 1;
        }
        let fa_mid = &fa_ids[fpre..fa_ids.len() - fsuf];
        let fb_mid = &fb_ids[fpre..fb_ids.len() - fsuf];
        if !fa_mid.is_empty() && !fb_mid.is_empty() {
            let max_d = (fa_mid.len() + fb_mid.len() + 1) / 2;
            let vlen = 2 * max_d + 3;
            let mut vf = vec![0isize; vlen];
            let mut vb = vec![0isize; vlen];
            lcs_rec(fa_mid, fb_mid, fpre, fpre, &mut vf, &mut vb, minimal, &mut matches);
        }
        let a_s0 = fa_ids.len() - fsuf;
        let b_s0 = fb_ids.len() - fsuf;
        for t in 0..fsuf {
            matches.push((a_s0 + t, b_s0 + t));
        }
    }

    // GNU diffutils shift_boundaries post-pass: coalesce adjacent runs and align boundaries cleanly.
    let mut changed_a = vec![true; a.len()];
    let mut changed_b = vec![true; b.len()];
    for i in 0..pre {
        changed_a[i] = false;
        changed_b[i] = false;
    }
    for &(fi, fj) in &matches {
        changed_a[fa_pos[fi]] = false;
        changed_b[fb_pos[fj]] = false;
    }
    let a_end = a.len() - suf;
    let b_end = b.len() - suf;
    for i in 0..suf {
        changed_a[a_end + i] = false;
        changed_b[b_end + i] = false;
    }
    shift_boundaries(&mut changed_a, a, &changed_b);
    shift_boundaries(&mut changed_b, b, &changed_a);

    // Reconstruct canonical edit script (within each hunk, all Dels precede all Inss).
    let mut all = Vec::with_capacity(a.len() + b.len() - matches.len() - pre - suf);
    let (mut ia, mut ib) = (0usize, 0usize);
    while ia < a.len() || ib < b.len() {
        while ia < a.len() && changed_a[ia] {
            all.push(Edit::Del(ia));
            ia += 1;
        }
        while ib < b.len() && changed_b[ib] {
            all.push(Edit::Ins(ib));
            ib += 1;
        }
        if ia < a.len() && ib < b.len() {
            all.push(Edit::Eq(ia, ib));
            ia += 1;
            ib += 1;
        }
    }
    all
}

/// GNU diffutils `shift_boundaries`: shift changed runs across identical boundary lines to
/// merge adjacent hunks and prefer alignments paired with opposite-side changes (or furthest down).
fn shift_boundaries(changed: &mut [bool], seq: &[u32], other: &[bool]) {
    let n = changed.len();
    let m = other.len();
    let (mut i, mut j) = (0usize, 0usize);
    while i < n {
        while i < n && !changed[i] {
            while j < m && other[j] {
                j += 1;
            }
            i += 1;
            j += 1;
        }
        if i == n {
            break;
        }
        let mut start = i;
        while j < m && other[j] {
            j += 1;
        }
        loop {
            while i < n && changed[i] {
                i += 1;
            }
            let run_len = i - start;
            // Shift run upward as far as possible to catch merges with preceding runs.
            while start > 0 && seq[start - 1] == seq[i - 1] {
                start -= 1;
                i -= 1;
                changed[start] = true;
                changed[i] = false;
                while start > 0 && changed[start - 1] {
                    start -= 1;
                }
                while j > 0 && other[j - 1] {
                    j -= 1;
                }
                j -= 1;
            }
            let mut best_i = i;
            let mut best_j = j;
            let mut best_paired = j > 0 && other[j - 1];
            // Shift run downward as far as possible, recording the last position paired with `other`.
            while i < n && seq[start] == seq[i] {
                changed[start] = false;
                changed[i] = true;
                start += 1;
                i += 1;
                while i < n && changed[i] {
                    i += 1;
                }
                j += 1;
                while j < m && other[j] {
                    j += 1;
                }
                if j > 0 && other[j - 1] {
                    best_i = i;
                    best_j = j;
                    best_paired = true;
                }
            }
            if i - start > run_len {
                // Coalesced with a following run; repeat from the enlarged run.
                continue;
            }
            // If not at EOF and not paired with an opposite-side change, rewind to last paired spot.
            if i < n && !(j > 0 && other[j - 1]) && best_paired {
                while i > best_i {
                    start -= 1;
                    i -= 1;
                    changed[start] = true;
                    changed[i] = false;
                }
                j = best_j;
            }
            break;
        }
    }
}

fn expand_tabs(out: &mut Vec<u8>, text: &[u8], size: usize) {
    let mut col = 0usize;
    for chunk in text.utf8_chunks() {
        for c in chunk.valid().chars() {
            match c {
                '\t' => {
                    let spaces = size - col % size;
                    out.resize(out.len() + spaces, b' ');
                    col += spaces;
                }
                _ => {
                    out.extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes());
                    col = match c {
                        '\r' => 0,
                        '\x08' => col.saturating_sub(1),
                        _ => col + super::text::char_display_width(c) as usize,
                    };
                }
            }
        }
        out.extend_from_slice(chunk.invalid());
        col += chunk.invalid().len();
    }
}

fn emit_text(out: &mut Vec<u8>, text: &[u8], o: &Opts) {
    if o.expand_tabs && text.contains(&b'\t') { expand_tabs(out, text, o.tabsize); }
    else { out.extend_from_slice(text); }
}

fn end_line(out: &mut Vec<u8>, color: bool) {
    if color { out.extend_from_slice(b"\x1b[0m"); }
    out.push(b'\n');
}

fn push_line(out: &mut Vec<u8>, prefix: &[u8], l: &Line<'_>, o: &Opts, color: u8) {
    if o.color && color != 0 {
        let _ = write!(out, "\x1b[{}m", o.palette[if color == 31 { 2 } else { 3 }]);
    }
    if o.suppress_blank_empty && l.text.is_empty() {
        if prefix[0] != b' ' { out.push(prefix[0]); }
    } else if o.initial_tab {
        if prefix != b" " { out.push(prefix[0]); }
        out.push(b'\t');
    } else {
        out.extend_from_slice(prefix);
    }
    emit_text(out, l.text, o);
    end_line(out, o.color && color != 0);
    if l.no_nl { out.extend_from_slice(b"\\ No newline at end of file\n"); }
}

// GNU line and group formats share literal bytes, character escapes and numeric
// fields. The caller supplies the line- or group-specific substitutions.
fn render_format(out: &mut Vec<u8>, fmt: &str, mut field: impl FnMut(&mut Vec<u8>, u8, bool) -> Option<usize>) {
    fn operand(raw: &[u8], i: &mut usize, out: &mut Vec<u8>,
               field: &mut impl FnMut(&mut Vec<u8>, u8, bool) -> Option<usize>) -> Option<usize> {
        let key = *raw.get(*i)?;
        if !key.is_ascii_digit() {
            *i += 1;
            return field(out, key, true);
        }
        let start = *i;
        while raw.get(*i).is_some_and(u8::is_ascii_digit) { *i += 1; }
        std::str::from_utf8(&raw[start..*i]).ok()?.parse().ok()
    }

    fn size(raw: &[u8], i: &mut usize) -> usize {
        let mut n = 0;
        while let Some(&b) = raw.get(*i).filter(|b| b.is_ascii_digit()) {
            n = (10 * n + usize::from(b - b'0')).min(1_048_576);
            *i += 1;
        }
        n
    }

    let raw = crate::shell::decode_raw_bytes(fmt);
    // Save the enclosing branch and the pending else branch on the heap.
    // Skipped branches still consume escapes, but never expand lines.
    let mut branches: Vec<(bool, Option<bool>)> = Vec::new();
    let mut active = true;
    let mut i = 0;
    while i < raw.len() {
        if let Some((parent, alternate)) = branches.last_mut() {
            if raw[i] == b':' {
                if let Some(take_else) = alternate.take() {
                    active = take_else;
                    i += 1;
                    continue;
                }
            }
            if raw[i] == b')' && alternate.is_none() {
                active = *parent;
                branches.pop();
                i += 1;
                continue;
            }
        }
        if raw[i] != b'%' || i + 1 == raw.len() {
            if active { out.push(raw[i]); }
            i += 1;
            continue;
        }
        let start = i;
        i += 1;
        if raw[i] == b'%' { if active { out.push(b'%'); } i += 1; continue; }
        if raw[i] == b'(' {
            let mut j = i + 1;
            let condition = (|| {
                let a = operand(&raw, &mut j, out, &mut field)?;
                if raw.get(j) != Some(&b'=') { return None; }
                j += 1;
                let b = operand(&raw, &mut j, out, &mut field)?;
                (raw.get(j) == Some(&b'?')).then_some(a == b)
            })();
            if let Some(equal) = condition {
                branches.push((active, Some(active && !equal)));
                active &= equal;
                i = j + 1;
                continue;
            }
        }
        if raw[i..].starts_with(b"c'") {
            if let Some(len) = raw[i+2..].iter().position(|&b| b == b'\'') {
                let data = &raw[i+2..i+2+len];
                let value = match data {
                    [b'\\', oct @ ..] => std::str::from_utf8(oct).ok().and_then(|s| u8::from_str_radix(s, 8).ok()),
                    [b] => Some(*b),
                    _ => None,
                };
                if let Some(b) = value { if active { out.push(b); } i += len + 3; continue; }
            }
        }
        let left = raw[i] == b'-';
        i += usize::from(left);
        let zero = raw.get(i) == Some(&b'0');
        let width = size(&raw, &mut i);
        let precision = if raw.get(i) == Some(&b'.') {
            i += 1;
            Some(size(&raw, &mut i))
        } else { None };
        let numeric = raw.get(i).is_some_and(|b| b"doxX".contains(b));
        let kind = raw.get(i).copied();
        if numeric { i += 1; }
        if !active { continue; }
        if let Some(&key) = raw.get(i) {
            if let Some(value) = field(out, key, numeric) {
                if numeric {
                    let digits = match kind {
                        _ if value == 0 && precision == Some(0) => String::new(),
                        Some(b'o') => format!("{value:o}"),
                        Some(b'x') => format!("{value:x}"),
                        Some(b'X') => format!("{value:X}"),
                        _ => value.to_string(),
                    };
                    let min_digits = precision.unwrap_or(if zero && !left { width } else { 0 });
                    let spaces = width.saturating_sub(min_digits.max(digits.len()));
                    if !left { out.resize(out.len() + spaces, b' '); }
                    out.resize(out.len() + min_digits.saturating_sub(digits.len()), b'0');
                    out.extend_from_slice(digits.as_bytes());
                    if left { out.resize(out.len() + spaces, b' '); }
                }
                i += 1;
                continue;
            }
        }
        out.extend_from_slice(&raw[start..i]);
    }
}

fn format_lines(out: &mut Vec<u8>, lines: &[Line<'_>], first: usize, fmt: Option<&str>, o: &Opts) {
    for (index, line) in lines.iter().enumerate() {
        let emit = |out: &mut Vec<u8>, newline: bool| {
            emit_text(out, line.text, o);
            if newline && (!line.no_nl || (fmt.is_none() && !matches!(o.style, DiffStyle::Rcs))) { out.push(b'\n'); }
        };
        if let Some(fmt) = fmt {
            render_format(out, fmt, |out, key, numeric| match (numeric, key) {
                (true, b'n') => Some(first + index + 1),
                (false, b'L' | b'l') => { emit(out, key == b'L'); Some(0) }
                _ => None,
            });
        } else { emit(out, true); }
    }
}

fn formatted(script: &[Edit], ignored: &[bool], a: &[Line<'_>], b: &[Line<'_>], o: &Opts, out: &mut Vec<u8>) {
    let f = &o.formats;
    let common = |i: usize| ignored[i] || matches!(script[i], Edit::Eq(..));
    let (mut i, mut x, mut y) = (0, 0, 0);
    while i < script.len() {
        let unchanged = common(i);
        let (left, right) = (x, y);
        while i < script.len() && common(i) == unchanged {
            match script[i] {
                Edit::Eq(..) => { x += 1; y += 1; }
                Edit::Del(_) => x += 1,
                Edit::Ins(_) => y += 1,
            }
            i += 1;
        }
        let old = |out: &mut Vec<u8>| format_lines(out, &a[left..x], left, f.old.as_deref(), o);
        let new = |out: &mut Vec<u8>| format_lines(out, &b[right..y], right, f.new.as_deref(), o);
        if matches!(o.style, DiffStyle::Rcs) {
            // Both commands use original-file line numbers, including
            // the insertion following the last deleted line of a change.
            if unchanged { continue; }
            if x > left { let _ = writeln!(out, "d{} {}", left + 1, x - left); }
            if y > right {
                let _ = writeln!(out, "a{x} {}", y - right);
                new(out);
            }
        } else if unchanged && f.unchanged_group.is_none() {
            format_lines(out, &a[left..x], left, f.unchanged.as_deref(), o);
        } else if let Some(name) = &f.ifdef {
            let name = crate::shell::decode_raw_bytes(name);
            let directive = |out: &mut Vec<u8>, prefix: &[u8], suffix: &[u8]| {
                out.extend_from_slice(prefix);
                out.extend_from_slice(&name);
                out.extend_from_slice(suffix);
            };
            if x > left {
                directive(out, b"#ifndef ", b"\n");
                old(out);
                if !out.ends_with(b"\n") { out.push(b'\n'); }
                if y > right { directive(out, b"#else /* ", b" */\n"); }
            } else { directive(out, b"#ifdef ", b"\n"); }
            new(out);
            if !out.ends_with(b"\n") { out.push(b'\n'); }
            directive(out, if y == right { b"#endif /* ! " } else { b"#endif /* " }, b" */\n");
        } else {
            let group = |out: &mut Vec<u8>, fmt: &str| render_format(out, fmt, |out, key, numeric| {
                if numeric {
                    let (start, end) = if key.is_ascii_uppercase() { (right, y) } else { (left, x) };
                    return match key.to_ascii_lowercase() {
                        b'e' => Some(start), b'f' => Some(start + 1), b'l' => Some(end),
                        b'm' => Some(end + 1), b'n' => Some(end - start), _ => None,
                    };
                }
                match key {
                    b'<' => old(out),
                    b'>' => new(out),
                    b'=' => format_lines(out, &a[left..x], left, f.unchanged.as_deref(), o),
                    _ => return None,
                }
                Some(0)
            });
            if unchanged {
                group(out, f.unchanged_group.as_deref().unwrap());
            } else if let Some(fmt) = if x == left { f.new_group.as_ref().or(f.changed.as_ref()) }
                else if y == right { f.old_group.as_ref().or(f.changed.as_ref()) }
                else { f.changed.as_ref() }
            {
                group(out, fmt);
            } else {
                if x > left {
                    if let Some(fmt) = &f.old_group { group(out, fmt); } else { old(out); }
                }
                if y > right {
                    if let Some(fmt) = &f.new_group { group(out, fmt); } else { new(out); }
                }
            }
        }
    }
}

fn find_c_func<'a>(a: &'a [Line<'a>], before: usize) -> Option<&'a [u8]> {
    let mut k = before;
    while k > 0 {
        k -= 1;
        let t = a[k].text;
        if let Some(&b0) = t.first() {
            if b0.is_ascii_alphabetic() || b0 == b'_' || b0 == b'$' {
                let n = t.len().min(40);
                return Some(&t[..n]);
            }
        }
    }
    None
}

fn find_func_line<'a>(a: &'a [Line<'a>], before: usize, show_c_func: bool, re: Option<&DiffRegex>) -> Option<&'a [u8]> {
    if let Some(rx) = re {
        let mut k = before;
        while k > 0 {
            k -= 1;
            let t = a[k].text;
            if rx.is_match(t) {
                let n = t.len().min(40);
                return Some(&t[..n]);
            }
        }
        return None;
    }
    if show_c_func {
        return find_c_func(a, before);
    }
    None
}

// Group entire change runs before adding context. GNU diff joins an
// ignored run only if it starts inside the preceding context, and joins a
// significant run when the two context windows overlap or touch.
fn context_hunks(script: &[Edit], ignored: &[bool], ctx: usize) -> Vec<(usize, usize)> {
    let mut hunks = Vec::new();
    let mut i = 0;
    while i < script.len() {
        if matches!(script[i], Edit::Eq(..)) {
            i += 1;
            continue;
        }
        let start = i.saturating_sub(ctx);
        let mut significant = false;
        loop {
            significant |= !ignored[i];
            while i < script.len() && !matches!(script[i], Edit::Eq(..)) { i += 1; }
            let end = i;
            while i < script.len() && matches!(script[i], Edit::Eq(..)) { i += 1; }
            let gap = i - end;
            if i == script.len() || if ignored[i] { gap >= ctx } else { gap > ctx.saturating_mul(2) } {
                if significant { hunks.push((start, end + gap.min(ctx))); }
                break;
            }
        }
    }
    hunks
}

#[inline(never)]
fn unified(script: &[Edit], ignored: &[bool], a: &[Line<'_>], b: &[Line<'_>], ctx: usize, o: &Opts, out: &mut Vec<u8>) {
    let (show_c_func, func_re) = (o.show_c_func, o.show_func_re.as_ref());
    let (mut scan_idx, mut scan_a, mut scan_b) = (0usize, 0usize, 0usize);
    for (start, end) in context_hunks(script, ignored, ctx) {
        while scan_idx < start {
            match script[scan_idx] {
                Edit::Eq(..) => { scan_a += 1; scan_b += 1; }
                Edit::Del(_) => scan_a += 1,
                Edit::Ins(_) => scan_b += 1,
            }
            scan_idx += 1;
        }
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
            None => scan_a,
        };
        let b_start = match b0 {
            Some(y) => y + 1,
            None => scan_b,
        };
        if o.color { let _ = write!(out, "\x1b[{}m", o.palette[1]); }
        out.extend_from_slice(b"@@ -");
        if ac == 1 { let _ = write!(out, "{}", a_start); } else { let _ = write!(out, "{},{}", a_start, ac); }
        out.extend_from_slice(b" +");
        if bc == 1 { let _ = write!(out, "{}", b_start); } else { let _ = write!(out, "{},{}", b_start, bc); }
        out.extend_from_slice(b" @@");
        if show_c_func || func_re.is_some() {
            let before_idx = a0.unwrap_or(scan_a);
            if let Some(hdr) = find_func_line(a, before_idx, show_c_func, func_re) {
                out.push(b' ');
                out.extend_from_slice(hdr);
            }
        }
        end_line(out, o.color);
        for e in hunk {
            match *e {
                Edit::Eq(x, _) => push_line(out, b" ", &a[x], o, 0),
                Edit::Del(x) => push_line(out, b"-", &a[x], o, 31),
                Edit::Ins(y) => push_line(out, b"+", &b[y], o, 32),
            }
        }
    }
}

#[inline(never)]
fn context_diff(script: &[Edit], ignored: &[bool], a: &[Line<'_>], b: &[Line<'_>], ctx: usize, o: &Opts, out: &mut Vec<u8>) {
    let (show_c_func, func_re) = (o.show_c_func, o.show_func_re.as_ref());
    let (mut scan_idx, mut scan_a, mut scan_b) = (0usize, 0usize, 0usize);
    for (start, end) in context_hunks(script, ignored, ctx) {
        while scan_idx < start {
            match script[scan_idx] {
                Edit::Eq(..) => { scan_a += 1; scan_b += 1; }
                Edit::Del(_) => scan_a += 1,
                Edit::Ins(_) => scan_b += 1,
            }
            scan_idx += 1;
        }
        let hunk = &script[start..end];
        let mut a_lines: Vec<(&[u8], usize)> = Vec::new();
        let mut b_lines: Vec<(&[u8], usize)> = Vec::new();
        let (mut has_del, mut has_ins) = (false, false);
        let (mut a0, mut b0) = (None, None);
        let (mut ac, mut bc) = (0usize, 0usize);
        let mut k = 0usize;
        while k < hunk.len() {
            match hunk[k] {
                Edit::Eq(x, y) => {
                    a0.get_or_insert(x);
                    b0.get_or_insert(y);
                    ac += 1;
                    bc += 1;
                    a_lines.push((b"  ", x));
                    b_lines.push((b"  ", y));
                    k += 1;
                }
                _ => {
                    let run_start = k;
                    let (mut r_del, mut r_ins) = (false, false);
                    while k < hunk.len() && !matches!(hunk[k], Edit::Eq(..)) {
                        match hunk[k] {
                            Edit::Del(_) => r_del = true,
                            Edit::Ins(_) => r_ins = true,
                            Edit::Eq(..) => {}
                        }
                        k += 1;
                    }
                    if r_del { has_del = true; }
                    if r_ins { has_ins = true; }
                    let del_pfx: &[u8] = if r_ins { b"! " } else { b"- " };
                    let ins_pfx: &[u8] = if r_del { b"! " } else { b"+ " };
                    for e in &hunk[run_start..k] {
                        match *e {
                            Edit::Del(x) => {
                                a0.get_or_insert(x);
                                ac += 1;
                                a_lines.push((del_pfx, x));
                            }
                            Edit::Ins(y) => {
                                b0.get_or_insert(y);
                                bc += 1;
                                b_lines.push((ins_pfx, y));
                            }
                            Edit::Eq(..) => {}
                        }
                    }
                }
            }
        }
        let a_start = match a0 { Some(x) => x + 1, None => scan_a };
        let b_start = match b0 { Some(y) => y + 1, None => scan_b };
        out.extend_from_slice(b"***************");
        if show_c_func || func_re.is_some() {
            let before_idx = a0.unwrap_or(scan_a);
            if let Some(hdr) = find_func_line(a, before_idx, show_c_func, func_re) {
                out.push(b' ');
                out.extend_from_slice(hdr);
            }
        }
        out.push(b'\n');
        if o.color { let _ = write!(out, "\x1b[{}m", o.palette[1]); }
        out.extend_from_slice(b"*** ");
        if ac <= 1 {
            let _ = write!(out, "{}", a_start);
        } else {
            let _ = write!(out, "{},{}", a_start, a_start + ac - 1);
        }
        out.extend_from_slice(b" ****");
        end_line(out, o.color);
        if has_del {
            for (pfx, x) in &a_lines {
                push_line(out, pfx, &a[*x], o, 31);
            }
        }
        if o.color { let _ = write!(out, "\x1b[{}m", o.palette[1]); }
        out.extend_from_slice(b"--- ");
        if bc <= 1 {
            let _ = write!(out, "{}", b_start);
        } else {
            let _ = write!(out, "{},{}", b_start, b_start + bc - 1);
        }
        out.extend_from_slice(b" ----");
        end_line(out, o.color);
        if has_ins {
            for (pfx, y) in &b_lines {
                push_line(out, pfx, &b[*y], o, 32);
            }
        }
    }
}

#[inline(never)]
fn normal(script: &[Edit], ignored: &[bool], a: &[Line<'_>], b: &[Line<'_>], o: &Opts, out: &mut Vec<u8>) {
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
                if o.color { let _ = write!(out, "\x1b[{}m", o.palette[1]); }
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
                end_line(out, o.color);
                for &x in &dels {
                    push_line(out, b"< ", &a[x], o, 31);
                }
                if !dels.is_empty() && !ins.is_empty() {
                    out.extend_from_slice(b"---\n");
                }
                for &y in &ins {
                    push_line(out, b"> ", &b[y], o, 32);
                }
                na += dels.len();
                nb += ins.len();
            }
        }
    }
}

#[inline(never)]
fn ed_diff(script: &[Edit], ignored: &[bool], b: &[Line<'_>], forward: bool, o: &Opts, out: &mut Vec<u8>) {
    // Both formats address lines in the original file, including ignored hunks.
    let mut hunks: Vec<(usize, usize, Vec<usize>)> = Vec::new();
    let mut i = 0;
    let mut na = 0usize;
    while i < script.len() {
        match script[i] {
            Edit::Eq(..) => {
                na += 1;
                i += 1;
            }
            _ => {
                let mut del_cnt = 0usize;
                let mut ins = Vec::new();
                let mut all_ignored = true;
                while i < script.len() && !matches!(script[i], Edit::Eq(..)) {
                    if !ignored[i] {
                        all_ignored = false;
                    }
                    match script[i] {
                        Edit::Del(_) => del_cnt += 1,
                        Edit::Ins(y) => ins.push(y),
                        Edit::Eq(..) => {}
                    }
                    i += 1;
                }
                if !all_ignored {
                    hunks.push((na, del_cnt, ins));
                }
                na += del_cnt;
            }
        }
    }
    if !forward { hunks.reverse(); }
    for (na_before, del_cnt, ins) in hunks {
        let op = if ins.is_empty() { b'd' } else if del_cnt > 0 { b'c' } else { b'a' };
        if forward { out.push(op); }
        let _ = write!(out, "{}", na_before + usize::from(del_cnt > 0));
        if del_cnt > 1 {
            let _ = write!(out, "{}{}", if forward { ' ' } else { ',' }, na_before + del_cnt);
        }
        if !forward { out.push(op); }
        out.push(b'\n');
        let mut idx = 0usize;
        while idx < ins.len() {
            let line = b[ins[idx]].text;
            if !forward && line == b"." {
                out.extend_from_slice(b"..\n.\ns/.//\n");
                if idx + 1 < ins.len() {
                    out.extend_from_slice(b"a\n");
                }
            } else {
                emit_text(out, line, o);
                out.push(b'\n');
                if idx + 1 == ins.len() {
                    out.extend_from_slice(b".\n");
                }
            }
            idx += 1;
        }
    }
}

#[inline(never)]
fn side_by_side(script: &[Edit], ignored: &[bool], a: &[Line<'_>], b: &[Line<'_>], o: &Opts, out: &mut Vec<u8>, err: &mut Vec<u8>) -> i32 {
    let Opts { width, suppress_common, left_column, .. } = *o;
    if !VALID_WIDTH.contains(&width) {
        let _ = writeln!(err, "diff: invalid width '{}'", width);
        return 2;
    }
    let tab = o.tabsize;
    let step = if o.expand_tabs { 1 } else { tab };
    let col2 = ((width.saturating_add(step + 3) / 2) / step * step).min(width);
    let col2 = if col2 == 0 { width } else { col2 };
    let half = (width - col2).min(col2.saturating_sub(3));
    let gutter = (half + col2).saturating_sub(1) / 2;
    if !suppress_common {
        out.reserve(script.len().saturating_mul(width.saturating_add(2).min(160)).min(16 << 20));
    }
    let tab_from_to = |out: &mut Vec<u8>, from: usize, to: usize| {
        if from >= to {
            return;
        }
        if !o.expand_tabs && to / tab > from / tab {
            out.resize(out.len() + to / tab - from / tab, b'\t');
            out.resize(out.len() + to % tab, b' ');
        } else { out.resize(out.len() + to - from, b' '); }
    };
    let write_segment = |out: &mut Vec<u8>, text: &[u8], limit: usize| -> usize {
        let tabbed = memchr::memchr(b'\t', text).is_some();
        if !tabbed && text.is_ascii() && memchr::memchr(8, text).is_none() {
            let take = text.len().min(limit);
            emit_text(out, &text[..take], o);
            return take;
        }
        // Preserve the existing tabbed output at the first tab stop.
        let limit = if tabbed && half == tab { (width - 3) / 2 } else { limit };
        let mut col = 0usize;
        let mut take = 0usize;
        // Preserve malformed input byte-for-byte, but never split a valid scalar.
        for chunk in text.utf8_chunks() {
            for ch in chunk.valid().chars() {
                let next = match ch as u32 {
                    8 => col.saturating_sub(1),
                    9 => (col / tab + 1) * tab,
                    // Match the column widths used by wc -L for combining and wide characters.
                    0x0300..=0x036f | 0x1ab0..=0x1aff | 0x1dc0..=0x1dff | 0x200b..=0x200f
                    | 0x20d0..=0x20ff | 0xfe00..=0xfe0f | 0xfe20..=0xfe2f => col,
                    0x1100..=0x115f | 0x2329..=0x232a | 0x2e80..=0x303e | 0x3040..=0xa4cf
                    | 0xac00..=0xd7a3 | 0xf900..=0xfaff | 0xfe10..=0xfe19 | 0xfe30..=0xfe6f
                    | 0xff00..=0xff60 | 0xffe0..=0xffe6 | 0x1f300..=0x1faff | 0x20000..=0x3fffd => col + 2,
                    _ => col + 1,
                };
                if next > limit {
                    emit_text(out, &text[..take], o);
                    return col;
                }
                col = next;
                take += ch.len_utf8();
            }
            let n = chunk.invalid().len().min(limit - col);
            col += n;
            take += n;
            if n < chunk.invalid().len() { break; }
        }
        emit_text(out, &text[..take], o);
        col
    };
    let write_col = |out: &mut Vec<u8>, mut text: &[u8], origin: usize| {
        // A carriage return goes back to the physical margin. Restore
        // this column's origin even if the preceding segment was clipped.
        while let Some(end) = memchr::memchr(b'\r', text) {
            write_segment(out, &text[..end], half);
            out.push(b'\r');
            tab_from_to(out, 0, origin);
            text = &text[end + 1..];
        }
        write_segment(out, text, half)
    };
    // Ignored edits belong to the surrounding common block. Pair lines
    // positionally up to the next real change, then mark any surplus.
    let common = |i: usize| ignored[i] || matches!(script[i], Edit::Eq(..));
    let (mut i, mut x, mut y) = (0, 0, 0);
    while i < script.len() {
        let unchanged = common(i);
        let (left, right) = (x, y);
        while i < script.len() && common(i) == unchanged {
            match script[i] {
                Edit::Eq(..) => { x += 1; y += 1; }
                Edit::Del(_) => x += 1,
                Edit::Ins(_) => y += 1,
            }
            i += 1;
        }
        if unchanged && suppress_common { continue; }
        let paired = (x - left).min(y - right);
        for k in 0..paired {
            let (l, r) = (&a[left + k], &b[right + k]);
            let col = write_col(out, l.text, 0);
            if unchanged && left_column {
                tab_from_to(out, col, gutter);
                out.push(b'(');
                if !l.no_nl { out.push(b'\n'); }
                continue;
            }
            let from = if unchanged {
                col
            } else {
                tab_from_to(out, col, gutter);
                out.push(match (l.no_nl, r.no_nl) {
                    (true, false) => b'\\',
                    (false, true) => b'/',
                    _ => b'|',
                });
                gutter + 1
            };
            if !r.text.is_empty() {
                tab_from_to(out, from, col2);
                write_col(out, r.text, col2);
            }
            if !l.no_nl || !r.no_nl { out.push(b'\n'); }
        }
        for l in &a[left + paired..x] {
            let col = write_col(out, l.text, 0);
            tab_from_to(out, col, gutter);
            out.push(if unchanged { b'(' } else { b'<' });
            if !l.no_nl { out.push(b'\n'); }
        }
        if unchanged && left_column { continue; }
        for r in &b[right + paired..y] {
            tab_from_to(out, 0, gutter);
            out.push(if unchanged { b')' } else { b'>' });
            if !r.text.is_empty() { tab_from_to(out, gutter + 1, col2); }
            write_col(out, r.text, col2);
            if !r.no_nl { out.push(b'\n'); }
        }
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dp_lcs_len(a: &[u32], b: &[u32]) -> usize {
        let m = b.len();
        let mut prev = vec![0usize; m + 1];
        let mut cur = vec![0usize; m + 1];
        for &x in a {
            for (j, &y) in b.iter().enumerate() {
                cur[j + 1] = if x == y { prev[j] + 1 } else { prev[j + 1].max(cur[j]) };
            }
            std::mem::swap(&mut prev, &mut cur);
        }
        prev[m]
    }

    #[test]
    fn linear_myers_matches_dp_oracle() {
        let mut seed: u64 = 0x1234_5678_9abc_def0;
        let mut next = || -> u64 {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        let fixed: &[(&[u32], &[u32])] = &[
            (&[], &[]),
            (&[1], &[]),
            (&[], &[1]),
            (&[1], &[1]),
            (&[1], &[2]),
            (&[1, 2], &[2, 1]),
            (&[1, 2, 3], &[4, 5]),
            (&[0, 1, 0, 1, 0], &[1, 0, 1, 0, 1, 0, 1]),
            (&[0], &[1, 2, 0, 3, 4, 5, 6, 7]),
            (&[1, 2, 0, 3, 4, 5, 6, 7], &[0]),
        ];
        for &(a, b) in fixed {
            let max_id = a.iter().chain(b.iter()).copied().max().map_or(0, |v| v as usize + 1);
            let script = myers_linear(a, b, max_id, false, 0);
            let eqs = script.iter().filter(|e| matches!(e, Edit::Eq(..))).count();
            assert_eq!(eqs, dp_lcs_len(a, b), "fixed mismatch a={a:?} b={b:?}");
            let (mut ia, mut ib) = (0, 0);
            for e in script {
                match e {
                    Edit::Eq(x, y) => { assert_eq!((x, y), (ia, ib)); assert_eq!(a[x], b[y]); ia += 1; ib += 1; }
                    Edit::Del(x) => { assert_eq!(x, ia); ia += 1; }
                    Edit::Ins(y) => { assert_eq!(y, ib); ib += 1; }
                }
            }
            assert_eq!((ia, ib), (a.len(), b.len()));
        }
        for case in 0..500 {
            let alpha = match case % 5 { 0 => 2u32, 1 => 3, 2 => 5, 3 => 12, _ => 30 };
            let n = (next() % 45) as usize;
            let m = (next() % 45) as usize;
            let a: Vec<u32> = (0..n).map(|_| (next() as u32) % alpha).collect();
            let b: Vec<u32> = (0..m).map(|_| (next() as u32) % alpha).collect();
            let script = myers_linear(&a, &b, alpha as usize, false, 0);
            let eqs = script.iter().filter(|e| matches!(e, Edit::Eq(..))).count();
            assert_eq!(eqs, dp_lcs_len(&a, &b), "case={case} a={a:?} b={b:?}");
            let (mut ia, mut ib) = (0, 0);
            for e in script {
                match e {
                    Edit::Eq(x, y) => { assert_eq!((x, y), (ia, ib)); assert_eq!(a[x], b[y]); ia += 1; ib += 1; }
                    Edit::Del(x) => { assert_eq!(x, ia); ia += 1; }
                    Edit::Ins(y) => { assert_eq!(y, ib); ib += 1; }
                }
            }
            assert_eq!((ia, ib), (a.len(), b.len()));
        }
    }
}
