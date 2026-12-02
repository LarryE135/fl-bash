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

const BUILTIN_APPLETS: &[&str] = &[
    // Text & stream utilities (self-written, in-process capable)
    "cat", "head", "tail", "wc", "sort", "uniq", "cut", "tr", "seq", "tee", "tac", "paste",
    "comm", "nl", "fold", "base64", "join", "split", "od", "expr", "yes", "shuf", "basename",
    "dirname", "sed",
    // Filesystem utilities (self-written, in-process capable)
    "mkdir", "rm", "rmdir", "cp", "mv", "touch", "ls", "ln", "realpath", "mktemp", "du",
    // System & time utilities (self-written)
    "env", "date", "sleep", "printenv", "uname", "whoami",
    // Core specialized applets
    "awk", "gawk", "diff", "cygpath", "grep", "egrep", "fgrep", "find", "xargs",
    "md5sum", "sha256sum", "timeout", "jq", "nproc", "cmp",
];

/// Applets that only stand in when the real program is not on PATH (a minimal jq must never
/// shadow a real one). `FLASH_SH_JQ=builtin` forces flash-sh's own.
pub fn path_first(name: &str) -> bool {
    name == "jq" && std::env::var_os("FLASH_SH_JQ").map_or(true, |v| v != "builtin")
}

pub fn has(name: &str) -> bool {
    BUILTIN_APPLETS.contains(&name)
}

pub fn names() -> Vec<&'static str> {
    let mut v: Vec<&str> = BUILTIN_APPLETS.to_vec();
    v.sort();
    v
}

/// Entry point in the applet process. `args[0]` is the applet name.
pub fn run(args: Vec<String>) -> i32 {
    let name = args[0].clone();
    let rest: Vec<String> = args[1..].to_vec();
    let io = crate::shell::Io::from_std();
    let cwd = std::env::current_dir().unwrap_or_default();
    match name.as_str() {
        "grep" => grep::main(rest),
        "egrep" => grep::main(std::iter::once("-E".to_string()).chain(rest).collect()),
        "fgrep" => grep::main(std::iter::once("-F".to_string()).chain(rest).collect()),
        "awk" | "gawk" => awk::main(rest),
        "sed" => sed::run(rest, &io, cwd),
        "diff" => diff::main(rest),
        "cygpath" => crate::path::cygpath_main(rest),
        "find" => find::main(rest),
        "xargs" => xargs::main(rest),
        "jq" => jq::main(rest),
        "nproc" => small::nproc(&rest, &io),
        "cmp" => small::cmp(&rest, &io, &cwd),
        "timeout" => {
            crate::proc::init_applet_tree();
            let mut sh = crate::shell::Shell::new("timeout", vec![]);
            crate::timeout::run(&mut sh, &args, &[], &io)
        }
        "md5sum" => sums::run(sums::Algo::Md5, rest, &io, cwd),
        "sha256sum" => sums::run(sums::Algo::Sha256, rest, &io, cwd),
        // Text utilities
        "cat" => text::cat(&rest, &io, &cwd),
        "head" => text::head(&rest, &io, &cwd),
        "tail" => text::tail(&rest, &io, &cwd),
        "wc" => text::wc(&rest, &io, &cwd),
        "sort" => text::sort(&rest, &io, &cwd),
        "uniq" => text::uniq(&rest, &io, &cwd),
        "cut" => text::cut(&rest, &io, &cwd),
        "tr" => text::tr(&rest, &io),
        "tee" => text::tee(&rest, &io, &cwd),
        "tac" => text::tac(&rest, &io, &cwd),
        "paste" => text::paste(&rest, &io, &cwd),
        "comm" => text::comm(&rest, &io, &cwd),
        "nl" => text::nl(&rest, &io, &cwd),
        "fold" => text::fold(&rest, &io, &cwd),
        "join" => text::join(&rest, &io, &cwd),
        "split" => text::split(&rest, &io, &cwd),
        "shuf" => text::shuf(&rest, &io, &cwd),
        "base64" => text::base64(&rest, &io, &cwd),
        "od" => text::od(&rest, &io, &cwd),
        "seq" => text::seq(&rest, &io),
        "expr" => text::expr(&rest, &io),
        "basename" => text::basename(&rest, &io),
        "dirname" => text::dirname(&rest, &io),
        "yes" => text::yes(&rest, &io),
        // Filesystem utilities
        "mkdir" => fs_ops::mkdir(&rest, &io, &cwd),
        "rm" => fs_ops::rm(&rest, &io, &cwd),
        "rmdir" => fs_ops::rmdir(&rest, &io, &cwd),
        "cp" => fs_ops::cp(&rest, &io, &cwd),
        "mv" => fs_ops::mv(&rest, &io, &cwd),
        "touch" => fs_ops::touch(&rest, &io, &cwd),
        "ls" => fs_ops::ls(&rest, &io, &cwd),
        "ln" => fs_ops::ln(&rest, &io, &cwd),
        "realpath" => fs_ops::realpath(&rest, &io, &cwd),
        "mktemp" => fs_ops::mktemp(&rest, &io, &cwd),
        "du" => fs_ops::du(&rest, &io, &cwd),
        // System & time utilities
        "date" => {
            let tz = std::env::var("TZ").ok();
            sys_ops::date(&rest, &io, &cwd, tz.as_deref())
        }
        "sleep" => sys_ops::sleep_cmd(&rest, &io),
        "env" => sys_ops::env_main(&rest, &io),
        "printenv" => sys_ops::printenv_main(&rest, &io),
        "uname" => sys_ops::uname(&rest, &io),
        "whoami" => sys_ops::whoami(&rest, &io),
        _ => {
            eprintln!("flash-sh: {}: no such applet", name);
            127
        }
    }
}
