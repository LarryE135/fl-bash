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
    v.sort_unstable();
    v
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
    } else if name == "wc" && text::is_c_locale_env() {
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
