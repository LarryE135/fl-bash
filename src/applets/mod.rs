//! "Applets": common Unix commands compiled directly into flash-sh (multi-call binary).
//! Most run in-process via `crate::fast::try_run` (zero Windows process-spawn overhead);
//! commands that spawn children or are invoked externally via `FLASH_SH_APPLET=1` enter here.
pub mod awk;
pub mod diff;
pub mod find;
pub mod fs_ops;
pub mod grep;
pub mod jq;
pub mod sed;
pub mod small;
pub mod sums;
pub mod sys_ops;
pub mod text;
pub mod xargs;

const BUILTIN_APPLETS: &str = "awk base64 basename cat cmp comm cp cut cygpath date diff dirname du egrep env expand expr fgrep find fold gawk grep head join jq ln ls md5sum mkdir mktemp mv nl nproc od paste printenv readlink realpath rm rmdir sed seq sha256sum shuf sleep sort split tac tail tee timeout touch tr uname unexpand uniq wc whoami xargs yes";

/// Applets that only stand in when the real program is not on PATH (a minimal jq must never
/// shadow a real one). `FLASH_SH_JQ=builtin` forces flash-sh's own.
pub fn path_first(name: &str) -> bool {
    name == "jq" && std::env::var_os("FLASH_SH_JQ").map_or(true, |v| v != "builtin")
}

pub fn has(name: &str) -> bool {
    matches!(
        name,
        "awk" | "base64" | "basename" | "cat" | "cmp" | "comm" | "cp" | "cut" | "cygpath" | "date"
            | "diff" | "dirname" | "du" | "egrep" | "env" | "expand" | "expr" | "fgrep" | "find" | "fold"
            | "gawk" | "grep" | "head" | "join" | "jq" | "ln" | "ls" | "md5sum" | "mkdir"
            | "mktemp" | "mv" | "nl" | "nproc" | "od" | "paste" | "printenv" | "readlink" | "realpath" | "rm"
            | "rmdir" | "sed" | "seq" | "sha256sum" | "shuf" | "sleep" | "sort" | "split" | "tac"
            | "tail" | "tee" | "timeout" | "touch" | "tr" | "uname" | "unexpand" | "uniq" | "wc" | "whoami"
            | "xargs" | "yes"
    )
}

/// Non-generic in-place O(n log n) heapsort: `op(i, j, false)` returns `a[i] < a[j]`,
/// and `op(i, j, true)` swaps `i` and `j`. Lets cold metadata sorts share one ~250 B body
/// instead of ~3 KB of monomorphized `slice::sort_unstable` per element type.
pub fn compact_sort(n: usize, op: &mut dyn FnMut(usize, usize, bool) -> bool) {
    if n < 2 { return; }
    fn sift(mut i: usize, end: usize, op: &mut dyn FnMut(usize, usize, bool) -> bool) {
        loop {
            let mut c = (i << 1) + 1;
            if c >= end { break; }
            if c + 1 < end && op(c, c + 1, false) { c += 1; }
            if op(i, c, false) { op(i, c, true); i = c; } else { break; }
        }
    }
    for start in (0..n / 2).rev() { sift(start, n, op); }
    for end in (1..n).rev() { op(0, end, true); sift(0, end, op); }
}

#[inline]
pub fn sort_cold<T>(s: &mut [T], mut cmp: impl FnMut(&T, &T) -> std::cmp::Ordering) {
    compact_sort(s.len(), &mut |i, j, sw| {
        if sw { s.swap(i, j); false } else { cmp(&s[i], &s[j]) == std::cmp::Ordering::Less }
    });
}

pub fn sort_strs(s: &mut [String]) {
    sort_cold(s, String::cmp);
}

pub fn sort_dir_entries(s: &mut [std::fs::DirEntry]) {
    sort_cold(s, cmp_dir_entry);
}

pub fn names() -> &'static str {
    BUILTIN_APPLETS
}

pub fn cmp_dir_entry(a: &std::fs::DirEntry, b: &std::fs::DirEntry) -> std::cmp::Ordering {
    a.file_name().cmp(&b.file_name())
}

#[cold]
#[inline(never)]
pub fn err_invalid_opt(io: &crate::shell::Io, cmd: &str, c: char) {
    io.errf(format_args!("{}: invalid option -- '{}'\n", cmd, c));
}

#[cold]
#[inline(never)]
pub fn err_invalid_opt_str(io: &crate::shell::Io, cmd: &str, opt: &str) {
    io.errf(format_args!("{}: invalid option '{}'\n", cmd, opt));
}

#[cold]
#[inline(never)]
pub fn err_unrec_opt(io: &crate::shell::Io, cmd: &str, opt: &str) {
    io.errf(format_args!("{}: unrecognized option '{}'\n", cmd, opt));
}

#[cold]
#[inline(never)]
pub fn err_opt_arg(io: &crate::shell::Io, cmd: &str, opt: &str) {
    io.errf(format_args!("{}: option '{}' requires an argument\n", cmd, opt));
}

#[cold]
#[inline(never)]
pub fn err_io(io: &crate::shell::Io, cmd: &str, path: &str, e: &std::io::Error) {
    io.errf(format_args!("{}: {}: {}\n", cmd, path, crate::shell::io_err_text(e)));
}

#[cold]
pub(super) fn output_error(io: &crate::shell::Io, cmd: &str, e: &std::io::Error, code: i32) -> i32 {
    if e.kind() == std::io::ErrorKind::BrokenPipe || e.raw_os_error() == Some(232) {
        return 141;
    }
    err_io(io, cmd, "write error", e);
    code
}

// Some streaming paths can only report "stop writing". Preserve the first
// actual error below the buffer, including failures of a direct large write.
pub(super) struct CheckedOutput<'a> {
    file: &'a std::fs::File,
    error: Option<std::io::Error>,
}

impl<'a> CheckedOutput<'a> {
    pub fn new(file: &'a std::fs::File) -> Self {
        Self { file, error: None }
    }

    pub fn finish(out: &mut std::io::BufWriter<Self>, io: &crate::shell::Io, cmd: &str, status: i32, flush_code: i32) -> i32 {
        // grep and awk report an error during processing as 2. At normal
        // shutdown gawk reports 1 for a failure flushing its last buffer.
        if let Some(e) = &out.get_ref().error {
            return output_error(io, cmd, e, 2);
        }
        if let Err(e) = std::io::Write::flush(out) {
            return output_error(io, cmd, out.get_ref().error.as_ref().unwrap_or(&e), flush_code);
        }
        status
    }

    fn record<T>(&mut self, result: std::io::Result<T>) -> std::io::Result<T> {
        result.map_err(|e| {
            let kind = e.kind();
            if kind != std::io::ErrorKind::Interrupted && self.error.is_none() {
                self.error = Some(e);
            }
            kind.into()
        })
    }
}

impl std::io::Write for CheckedOutput<'_> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if let Some(e) = &self.error { return Err(e.kind().into()); }
        let result = self.file.write(buf);
        self.record(match result {
            Ok(0) if !buf.is_empty() => Err(std::io::ErrorKind::WriteZero.into()),
            other => other,
        })
    }

    fn flush(&mut self) -> std::io::Result<()> {
        let result = self.file.flush();
        self.record(result)
    }
}

#[cold]
#[inline(never)]
pub fn err_msg(io: &crate::shell::Io, cmd: &str, msg: &str) {
    io.errf(format_args!("{}: {}\n", cmd, msg));
}

#[cold]
#[inline(never)]
pub fn err_extra(io: &crate::shell::Io, cmd: &str, arg: &str) {
    io.errf(format_args!("{}: extra operand '{}'\n", cmd, arg));
}

#[cold]
#[inline(never)]
pub fn err_path_msg(io: &crate::shell::Io, cmd: &str, path: &str, msg: &str) {
    io.errf(format_args!("{}: {}: {}\n", cmd, path, msg));
}

#[cold]
#[inline(never)]
pub fn err_val(io: &crate::shell::Io, cmd: &str, what: &str, val: &str) {
    io.errf(format_args!("{}: {} '{}'\n", cmd, what, val));
}

#[cold]
#[inline(never)]
pub fn err_arg_for(io: &crate::shell::Io, cmd: &str, val: &str, opt: &str) {
    io.errf(format_args!("{}: invalid argument '{}' for '{}'\n", cmd, val, opt));
}

pub(crate) fn locale_cat_from(cat: &str, get: impl Fn(&str) -> Option<String>) -> Option<String> {
    ["LC_ALL", cat, "LANG"].into_iter().find_map(|key| get(key).filter(|v| !v.is_empty()))
}

fn env_locale_cat(cat: &str) -> Option<String> {
    locale_cat_from(cat, |key| std::env::var(key).ok())
}

pub fn listing_ctx(c: bool, posix: bool, tz: Option<String>) -> Option<String> {
    if !c && !posix && tz.is_none() { return None; }
    Some(format!("{}{}\0{}", if c { "C" } else { "" }, if posix { "P" } else { "" }, tz.unwrap_or_default()))
}

pub fn env_applet_ctx(name: &str) -> Option<String> {
    if matches!(name, "date" | "touch") {
        std::env::var("TZ").ok()
    } else if name == "mktemp" {
        std::env::var_os("TMPDIR").map(|v| v.to_string_lossy().into_owned())
    } else if name == "du" {
        let block = ["DU_BLOCK_SIZE", "BLOCK_SIZE", "BLOCKSIZE"].iter().find_map(|k| std::env::var(k).ok())
            .or_else(|| std::env::var_os("POSIXLY_CORRECT").map(|_| "512".into()));
        Some(format!("{}\0{}", block.unwrap_or_default(), std::env::var("TZ").unwrap_or_default()))
    } else if name == "wc" {
        let c = text::is_c_locale_env();
        let p = std::env::var_os("POSIXLY_CORRECT").is_some();
        match (c, p) {
            (true, true) => Some("CP".to_string()),
            (true, false) => Some("C".to_string()),
            (false, true) => Some("P".to_string()),
            (false, false) => None,
        }
    } else if name == "uniq" {
        text::uniq_locale_ctx(env_locale_cat("LC_CTYPE").as_deref())
    } else if name == "seq" {
        if text::is_comma_decimal_locale(env_locale_cat("LC_NUMERIC").as_deref()) { Some(",".to_string()) } else { None }
    } else if name == "sort" {
        text::sort_numeric_ctx(env_locale_cat("LC_NUMERIC").as_deref())
    } else if name == "comm" {
        match env_locale_cat("LC_COLLATE").as_deref() {
            None | Some("C") | Some("POSIX") | Some("C.UTF-8") | Some("C.utf8") => None,
            Some(s) => Some(s.to_string()),
        }
    } else if matches!(name, "find" | "ls") {
        let p = name == "ls" && std::env::var_os("POSIXLY_CORRECT").is_some();
        listing_ctx(text::is_c_locale_env(), p, std::env::var("TZ").ok())
    } else if name == "cut" {
        text::byte_offsets_locale(env_locale_cat("LC_CTYPE").as_deref()).then(|| "C".into())
    } else if matches!(name, "awk" | "gawk" | "sed" | "expr" | "grep" | "egrep" | "fgrep" | "nl" | "expand" | "unexpand" | "join" | "cmp" | "diff") && text::is_c_locale_env() {
        Some("C".to_string())
    } else if matches!(name, "basename" | "dirname") && std::env::var_os("POSIXLY_CORRECT").is_some() {
        Some("P".to_string())
    } else if name == "nproc" {
        let num = std::env::var("OMP_NUM_THREADS").unwrap_or_default();
        let lim = std::env::var("OMP_THREAD_LIMIT").unwrap_or_default();
        Some(format!("{}\0{}", num, lim))
    } else {
        None
    }
}

/// Entry point in the applet process. `args[0]` is the applet name.
pub fn run(args: Vec<String>, extra_fds: Option<&str>) -> i32 {
    let name = args[0].as_str();
    let mut io = crate::shell::Io::from_std();
    io.adopt_inherited_extra_fds(extra_fds);
    let cwd = std::env::current_dir().unwrap_or_default();
    let tz = env_applet_ctx(xargs::context_name(&args));
    if let Some(code) = crate::fast::try_run_stateless(&args, &cwd, tz.as_deref(), &io) {
        return code;
    }
    let rest = &args[1..];
    let extra = io.extra.is_some() || io.fds[3..].iter().any(Option::is_some);
    match name {
        "sed" => sed::run_with_env(
            rest.to_vec(), &io, cwd, tz.as_deref() == Some("C"), std::env::var_os("POSIXLY_CORRECT").is_some(), None,
        ),
        "awk" | "gawk" if extra => awk::run(rest.to_vec(), &io, cwd, tz.as_deref() == Some("C")),
        "awk" | "gawk" => awk::main(rest.to_vec()),
        "find" if extra => find::run_inproc_with_ctx(rest.to_vec(), &io, cwd, tz.as_deref()),
        "jq" if extra => jq::run(rest.to_vec(), &io, cwd),
        "find" => find::main(rest.to_vec()),
        "xargs" => xargs::main(rest.to_vec(), &io),
        "jq" => jq::main(rest.to_vec()),
        "timeout" => {
            crate::proc::init_applet_tree();
            let mut sh = crate::shell::Shell::new("timeout", vec![]);
            crate::timeout::run(&mut sh, &args, &[], &io)
        }
        "split" => text::split(rest, &io, &cwd),
        "sleep" => sys_ops::sleep_cmd(rest, &io),
        "env" => sys_ops::env_main(rest, &io),
        "printenv" => sys_ops::printenv_main(rest, &io),
        _ => {
            eprintln!("flash-sh: {}: no such applet", name);
            127
        }
    }
}
