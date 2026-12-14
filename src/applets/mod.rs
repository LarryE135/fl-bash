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

const BUILTIN_APPLETS: &str = "awk base64 basename cat cmp comm cp cut cygpath date diff dirname du egrep env expr fgrep find fold gawk grep head join jq ln ls md5sum mkdir mktemp mv nl nproc od paste printenv realpath rm rmdir sed seq sha256sum shuf sleep sort split tac tail tee timeout touch tr uname uniq wc whoami xargs yes";

/// Applets that only stand in when the real program is not on PATH (a minimal jq must never
/// shadow a real one). `FLASH_SH_JQ=builtin` forces flash-sh's own.
pub fn path_first(name: &str) -> bool {
    name == "jq" && std::env::var_os("FLASH_SH_JQ").map_or(true, |v| v != "builtin")
}

pub fn has(name: &str) -> bool {
    matches!(
        name,
        "awk" | "base64" | "basename" | "cat" | "cmp" | "comm" | "cp" | "cut" | "cygpath" | "date"
            | "diff" | "dirname" | "du" | "egrep" | "env" | "expr" | "fgrep" | "find" | "fold"
            | "gawk" | "grep" | "head" | "join" | "jq" | "ln" | "ls" | "md5sum" | "mkdir"
            | "mktemp" | "mv" | "nl" | "nproc" | "od" | "paste" | "printenv" | "realpath" | "rm"
            | "rmdir" | "sed" | "seq" | "sha256sum" | "shuf" | "sleep" | "sort" | "split" | "tac"
            | "tail" | "tee" | "timeout" | "touch" | "tr" | "uname" | "uniq" | "wc" | "whoami"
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

/// Entry point in the applet process. `args[0]` is the applet name.
pub fn run(args: Vec<String>) -> i32 {
    let name = args[0].as_str();
    let io = crate::shell::Io::from_std();
    let cwd = std::env::current_dir().unwrap_or_default();
    let tz = if name == "date" {
        std::env::var("TZ").ok()
    } else if matches!(name, "wc" | "sed") && text::is_c_locale_env() {
        Some("C".to_string())
    } else {
        None
    };
    if let Some(code) = crate::fast::try_run_stateless(&args, &cwd, tz.as_deref(), &io) {
        return code;
    }
    let rest = &args[1..];
    match name {
        "awk" | "gawk" => awk::main(rest.to_vec()),
        "find" => find::main(rest.to_vec()),
        "xargs" => xargs::main(rest.to_vec()),
        "jq" => jq::main(rest.to_vec()),
        "timeout" => {
            crate::proc::init_applet_tree();
            let mut sh = crate::shell::Shell::new("timeout", vec![]);
            crate::timeout::run(&mut sh, &args, &[], &io)
        }
        "sleep" => sys_ops::sleep_cmd(rest, &io),
        "env" => sys_ops::env_main(rest, &io),
        "printenv" => sys_ops::printenv_main(rest, &io),
        _ => {
            eprintln!("flash-sh: {}: no such applet", name);
            127
        }
    }
}
