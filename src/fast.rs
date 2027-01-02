//! In-process fast paths for built-in applets: avoids Windows process-spawn latency (~15-20 ms
//! per command) by executing applets directly on the current thread (pipeline stages already run
//! on dedicated threads). `sleep`, `xargs`, `find -exec`, and `env CMD` spawn child processes
//! so Job Object termination and external environment isolation work as expected.
use crate::applets::{fs_ops, small, sys_ops, text};
use crate::shell::{Io, Shell};
use std::path::Path;

pub fn enabled() -> bool {
    use std::sync::OnceLock;
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("FLASH_SH_NO_INPROC").is_none())
}

/// Resolve only option names. Keep unknown and ambiguous names intact so
/// each caller can use its normal invalid-option path.
pub(crate) fn option_name<'a>(arg: &'a str, options: &[&'static str]) -> &'a str {
    let key = arg.split_once('=').map_or(arg, |(k, _)| k);
    if !key.starts_with("--") || key.len() == 2 { return key; }
    let mut matches = options.iter().copied().filter(|name| name.starts_with(key));
    match (matches.next(), matches.next()) {
        (Some(name), None) => name,
        _ => key,
    }
}

pub(crate) fn expand_option<'a>(arg: &'a str, options: &[&'static str]) -> std::borrow::Cow<'a, str> {
    if arg.starts_with("--") {
        let name = option_name(arg, options);
        if !arg.starts_with(name) {
            let suffix = &arg[arg.find('=').unwrap_or(arg.len())..];
            return format!("{name}{suffix}").into();
        }
    }
    arg.into()
}

fn awk_needs_shell_env(args: &[String]) -> bool {
    args.iter().any(|a| {
        a.contains("ENVIRON") || a.contains("SYMTAB")
            || a.contains("system") || a.contains("getline") || a.contains('@')
            || a.contains("strftime") || a.contains("mktime")
            || a.contains('|')
            || a == "-f"
            || a.starts_with("-f")
            // Numeric locale is independent of LC_CTYPE. Keep locale-sensitive
            // programs on the path which carries the shell's merged environment.
            || a == "-N"
            || matches!(option_name(a, crate::applets::awk::LONG_OPTIONS),
                "--file" | "--posix" | "--use-lc-numeric")
    })
}

fn jq_needs_shell_env(args: &[String]) -> bool {
    args.iter().any(|a| {
        a.contains("ENV") || a.contains("env")
            || (a.starts_with('-') && !a.starts_with("--") && a.contains('f'))
            || a == "--from-file" || a.starts_with("--from-file=")
    })
}

fn find_needs_subprocess(args: &[String]) -> bool {
    args.iter()
        .any(|a| matches!(a.as_str(), "-exec" | "-execdir" | "-ok" | "-okdir" | "-newer"))
}

fn sed_needs_shell_env(args: &[String]) -> bool {
    let mut has_explicit_script = false;
    let mut first_non_opt: Option<&str> = None;
    let mut opts_done = false;
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        if !opts_done && a == "--" {
            opts_done = true;
            i += 1;
            continue;
        }
        if !opts_done && a.starts_with('-') && a.len() > 1 {
            let expanded = expand_option(a, crate::applets::sed::LONG_OPTIONS);
            let a = expanded.as_ref();
            if a == "--file" || a.starts_with("--file=") {
                return true;
            }
            if a == "--expression" {
                has_explicit_script = true;
                i += 1;
                if args.get(i).is_some_and(|s| s.contains('e')) {
                    return true;
                }
                i += 1;
                continue;
            }
            if let Some(s) = a.strip_prefix("--expression=") {
                has_explicit_script = true;
                if s.contains('e') {
                    return true;
                }
                i += 1;
                continue;
            }
            if !a.starts_with("--") {
                let bytes = a.as_bytes();
                let mut k = 1;
                while k < bytes.len() {
                    match bytes[k] {
                        b'f' => return true,
                        b'e' => {
                            has_explicit_script = true;
                            if k + 1 < bytes.len() {
                                if a[k + 1..].contains('e') {
                                    return true;
                                }
                            } else {
                                i += 1;
                                if args.get(i).is_some_and(|s| s.contains('e')) {
                                    return true;
                                }
                            }
                            break;
                        }
                        b'i' => break,
                        _ => {}
                    }
                    k += 1;
                }
                i += 1;
                continue;
            }
            i += 1;
            continue;
        }
        if first_non_opt.is_none() {
            first_non_opt = Some(a);
        }
        i += 1;
    }
    !has_explicit_script && first_non_opt.is_some_and(|s| s.contains('e'))
}

fn split_needs_env(args: &[String]) -> bool {
    args.iter().take_while(|a| *a != "--").any(|a| a == "--filter" || a.starts_with("--filter="))
}

/// True if `argv[0]` with `args` can execute completely statelessly (needs only `cwd`, optional
/// `TZ`, and `&Io` — no `&Shell` clone needed for pipeline stages).
pub fn is_stateless_applet(name: &str, args: &[String]) -> bool {
    match name {
        "cat" | "head" | "tail" | "wc" | "sort" | "uniq" | "cut" | "tr" | "tee" | "tac" | "paste"
        | "comm" | "nl" | "fold" | "expand" | "unexpand" | "join" | "shuf" | "base64" | "od" | "seq" | "expr"
        | "basename" | "dirname" | "yes" | "mkdir" | "rm" | "rmdir" | "cp" | "mv" | "touch"
        | "ls" | "ln" | "readlink" | "realpath" | "mktemp" | "du" | "date" | "uname" | "whoami"
        | "grep" | "egrep" | "fgrep" | "diff" | "cygpath" | "md5sum"
        | "sha256sum" | "nproc" | "cmp" => true,
        "split" => !split_needs_env(args),
        // The in-memory stage receives only LC_CTYPE. Scripts with N also
        // need the shell's exported POSIXLY_CORRECT, including an unset.
        "sed" => !sed_needs_shell_env(args) && !args.iter().any(|a| a.contains('N')),
        "awk" | "gawk" => !awk_needs_shell_env(args),
        "jq" => !jq_needs_shell_env(args),
        "find" => !find_needs_subprocess(args),
        "xargs" => crate::applets::xargs::is_inproc_eligible(args),
        _ => false,
    }
}

/// Run a stateless built-in applet without needing a `&Shell` reference.
pub fn try_run_stateless(argv: &[String], cwd: &Path, tz: Option<&str>, io: &Io) -> Option<i32> {
    crate::proc::check_shutdown();
    let args = &argv[1..];
    if io.fds[1].is_none() && matches!(argv[0].as_str(), "cat" | "tr") {
        io.errf(format_args!("{}: write error: Bad file descriptor\n", argv[0]));
        return Some(1);
    }
    match argv[0].as_str() {
        // Text utilities
        "cat" => Some(text::cat(args, io, cwd)),
        "head" => Some(text::head(args, io, cwd)),
        "tail" => Some(text::tail(args, io, cwd)),
        "wc" => Some(text::wc_with_ctx(args, io, cwd, tz)),
        "sort" => Some(text::sort_with_ctx(args, io, cwd, tz)),
        "uniq" => Some(text::uniq_with_ctx(args, io, cwd, tz)),
        "cut" => Some(text::cut_with_locale(args, io, cwd, tz == Some("C"))),
        "tr" => Some(text::tr(args, io)),
        "tee" => Some(text::tee(args, io, cwd)),
        "tac" => Some(text::tac(args, io, cwd)),
        "paste" => Some(text::paste(args, io, cwd)),
        "comm" => Some(text::comm_with_locale(args, io, cwd, tz)),
        "nl" => Some(text::nl_with_locale(args, io, cwd, tz == Some("C"))),
        "fold" => Some(text::fold(args, io, cwd)),
        "expand" => Some(text::expand_with_locale(args, io, cwd, tz == Some("C"))),
        "join" => Some(text::join_with_locale(args, io, cwd, tz == Some("C"))),
        "split" if !split_needs_env(args) => Some(text::split(args, io, cwd)),
        "unexpand" => Some(text::unexpand(args, io, cwd, tz == Some("C"))),
        "shuf" => Some(text::shuf(args, io, cwd)),
        "base64" => Some(text::base64(args, io, cwd)),
        "od" => Some(text::od(args, io, cwd)),
        "seq" => Some(text::seq_with_locale(args, io, tz == Some(","))),
        "expr" => Some(text::expr_with_locale(args, io, tz == Some("C"))),
        "basename" => Some(text::basename_with_posix(args, io, tz == Some("P"))),
        "dirname" => Some(text::dirname_with_posix(args, io, tz == Some("P"))),
        "yes" => Some(text::yes(args, io)),
        // Filesystem utilities
        "mkdir" => Some(fs_ops::mkdir(args, io, cwd)),
        "rm" => Some(fs_ops::rm(args, io, cwd)),
        "rmdir" => Some(fs_ops::rmdir(args, io, cwd)),
        "cp" => Some(fs_ops::cp_with_ctx(args, io, cwd, tz)),
        "mv" => Some(fs_ops::mv_with_ctx(args, io, cwd, tz)),
        "touch" => Some(fs_ops::touch_with_tz(args, io, cwd, tz)),
        "ls" => Some(fs_ops::ls_with_ctx(args, io, cwd, tz)),
        "ln" => Some(fs_ops::ln_with_ctx(args, io, cwd, tz)),
        "readlink" => Some(fs_ops::readlink(args, io, cwd)),
        "realpath" => Some(fs_ops::realpath(args, io, cwd)),
        "mktemp" => Some(match tz {
            Some(_) => fs_ops::mktemp_with_tmpdir(args, io, cwd, tz),
            None => fs_ops::mktemp(args, io, cwd),
        }),
        "du" => Some(fs_ops::du_with_block_env(args, io, cwd, tz)),
        // System & time utilities
        "date" => Some(sys_ops::date(args, io, cwd, tz)),
        "uname" => Some(sys_ops::uname(args, io)),
        "whoami" => Some(sys_ops::whoami(args, io)),
        // Specialized applets
        "sed" if !sed_needs_shell_env(args) => Some(crate::applets::sed::run_with_env(
            args.to_vec(), io, cwd.to_path_buf(), tz == Some("C"), std::env::var_os("POSIXLY_CORRECT").is_some(), None,
        )),
        "grep" | "egrep" | "fgrep" => {
            let mut a: Vec<String> = args.to_vec();
            match argv[0].as_str() {
                "egrep" => a.insert(0, "-E".into()),
                "fgrep" => a.insert(0, "-F".into()),
                _ => {}
            }
            Some(crate::applets::grep::run(a, io, cwd.to_path_buf(), tz == Some("C")))
        }
        "awk" | "gawk" if !awk_needs_shell_env(args) => Some(crate::applets::awk::run(args.to_vec(), io, cwd.to_path_buf(), tz == Some("C"))),
        "diff" => Some(crate::applets::diff::run(args.to_vec(), io, cwd.to_path_buf(), tz == Some("C"))),
        "jq" if !jq_needs_shell_env(args) => Some(crate::applets::jq::run(args.to_vec(), io, cwd.to_path_buf())),
        "cygpath" => Some(crate::path::cygpath(args, io, cwd)),
        "md5sum" => Some(crate::applets::sums::run(crate::applets::sums::Algo::Md5, args.to_vec(), io, cwd.to_path_buf())),
        "sha256sum" => Some(crate::applets::sums::run(crate::applets::sums::Algo::Sha256, args.to_vec(), io, cwd.to_path_buf())),
        "nproc" => Some(small::nproc_with_omp(args, io, tz)),
        "cmp" => Some(small::cmp_with_locale(args, io, cwd, tz == Some("C"))),
        "find" if !find_needs_subprocess(args) => {
            Some(crate::applets::find::run_inproc_with_ctx(args.to_vec(), io, cwd.to_path_buf(), tz))
        }
        "xargs" if crate::applets::xargs::is_inproc_eligible(args) => {
            Some(crate::applets::xargs::run_inproc(args.to_vec(), io, cwd.to_path_buf(), tz))
        }
        _ => None,
    }
}

fn merged_env(sh: &Shell, temps: &[(String, String)]) -> Vec<(String, String)> {
    let mut env = sh.export_env();
    for (k, v) in temps {
        if let Some(e) = env.iter_mut().find(|(ek, _)| {
            if crate::path::IS_WIN { ek.eq_ignore_ascii_case(k) } else { ek == k }
        }) {
            e.1 = v.clone();
        } else {
            env.push((k.clone(), v.clone()));
        }
    }
    env
}

fn shell_locale_cat(sh: &Shell, cat: &str, temps: &[(String, String)]) -> Option<String> {
    crate::applets::locale_cat_from(cat, |key| sh.get_exported(key, temps))
}

pub fn applet_ctx(sh: &Shell, name: &str, temps: &[(String, String)]) -> Option<String> {
    match name {
        #[cfg(windows)]
        "mktemp" => crate::path::shell_temp_value(sh, temps),
        #[cfg(unix)]
        "mktemp" => sh.get_exported("TMPDIR", temps),
        "date" | "touch" => sh.get_exported("TZ", temps),
        "du" => {
            let block = ["DU_BLOCK_SIZE", "BLOCK_SIZE", "BLOCKSIZE"].iter()
                .find_map(|k| sh.get_exported(k, temps))
                .or_else(|| sh.get_exported("POSIXLY_CORRECT", temps).map(|_| "512".into()));
            Some(format!("{}\0{}", block.unwrap_or_default(), sh.get_exported("TZ", temps).unwrap_or_default()))
        }
        "wc" => {
            let c = sh.is_c_locale(temps);
            let p = sh.get_exported("POSIXLY_CORRECT", temps).is_some();
            match (c, p) {
                (true, true) => Some("CP".to_string()),
                (true, false) => Some("C".to_string()),
                (false, true) => Some("P".to_string()),
                (false, false) => None,
            }
        }
        "uniq" => {
            let loc = shell_locale_cat(sh, "LC_CTYPE", temps);
            text::uniq_locale_ctx(loc.as_deref())
        }
        "seq" => {
            let loc = shell_locale_cat(sh, "LC_NUMERIC", temps);
            if text::is_comma_decimal_locale(loc.as_deref()) { Some(",".to_string()) } else { None }
        }
        "sort" => {
            let loc = shell_locale_cat(sh, "LC_NUMERIC", temps);
            text::sort_numeric_ctx(loc.as_deref())
        }
        "comm" => {
            let loc = shell_locale_cat(sh, "LC_COLLATE", temps);
            match loc.as_deref() {
                None | Some("C") | Some("POSIX") | Some("C.UTF-8") | Some("C.utf8") => None,
                Some(s) => Some(s.to_string()),
            }
        }
        "find" | "ls" => {
            let p = name == "ls" && sh.get_exported("POSIXLY_CORRECT", temps).is_some();
            crate::applets::listing_ctx(sh.is_c_locale(temps), p, sh.get_exported("TZ", temps))
        }
        "cut" => text::byte_offsets_locale(shell_locale_cat(sh, "LC_CTYPE", temps).as_deref()).then(|| "C".into()),
        "awk" | "gawk" | "sed" | "expr" | "grep" | "egrep" | "fgrep" | "nl" | "expand" | "unexpand" | "join" | "cmp" | "diff" => {
            if sh.is_c_locale(temps) { Some("C".to_string()) } else { None }
        }
        "basename" | "dirname" => {
            let posix = sh.get_exported("POSIXLY_CORRECT", temps).is_some();
            if posix { Some("P".to_string()) } else { None }
        }
        "cp" | "mv" | "ln" => {
            let vc = sh.get_exported("VERSION_CONTROL", temps).unwrap_or_default();
            let suf = sh.get_exported("SIMPLE_BACKUP_SUFFIX", temps).unwrap_or_default();
            Some(format!("{}\0{}", vc, suf))
        }
        "nproc" => {
            let num = sh.get_exported("OMP_NUM_THREADS", temps).unwrap_or_default();
            let lim = sh.get_exported("OMP_THREAD_LIMIT", temps).unwrap_or_default();
            Some(format!("{}\0{}", num, lim))
        }
        _ => None,
    }
}

/// Try to run `argv` in-process. `None` = fall back to spawning the applet process.
pub fn try_run(sh: &Shell, argv: &[String], temps: &[(String, String)], io: &Io) -> Option<i32> {
    #[cfg(windows)]
    let _tmp = crate::path::shell_temp(sh, temps);
    let args = &argv[1..];
    match argv[0].as_str() {
        "printenv" => {
            let ev = if temps.is_empty() { sh.export_env() } else { merged_env(sh, temps) };
            Some(sys_ops::printenv_inproc(args, io, ev))
        }
        "env" => {
            let ev = if temps.is_empty() { sh.export_env() } else { merged_env(sh, temps) };
            sys_ops::env_inproc(args, io, ev)
        }
        "sed" => {
            let posix = sh.get_exported("POSIXLY_CORRECT", temps).is_some();
            let ev = if sed_needs_shell_env(args) || !temps.is_empty() {
                Some(merged_env(sh, temps))
            } else {
                None
            };
            Some(crate::applets::sed::run_with_env(args.to_vec(), io, sh.cwd.clone(), sh.is_c_locale(temps), posix, ev))
        }
        "awk" | "gawk" => {
            let ev = if awk_needs_shell_env(args) || !temps.is_empty() {
                Some(merged_env(sh, temps))
            } else {
                None
            };
            Some(crate::applets::awk::run_with_env(args.to_vec(), io, sh.cwd.clone(), ev, sh.is_c_locale(temps)))
        }
        "jq" => {
            let ev = if jq_needs_shell_env(args) || !temps.is_empty() {
                Some(merged_env(sh, temps))
            } else {
                None
            };
            Some(crate::applets::jq::run_with_env(args.to_vec(), io, sh.cwd.clone(), ev))
        }
        "xargs" => {
            let name = crate::applets::xargs::inproc_command(args)?;
            let ctx = applet_ctx(sh, name, temps);
            Some(crate::applets::xargs::run_inproc(args.to_vec(), io, sh.cwd.clone(), ctx.as_deref()))
        }
        name => {
            let ctx = applet_ctx(sh, name, temps);
            try_run_stateless(argv, &sh.cwd, ctx.as_deref(), io)
        }
    }
}

#[cfg(test)]
mod t {
    #[test]
    fn dirname() {
        for (a, b) in [("a/b", "a"), ("/a", "/"), ("a", "."), ("/", "/"), ("a/b/", "a"), ("//a//b//", "//a"), ("", ".")] {
            assert_eq!(super::text::dirname_bytes(a), b.as_bytes(), "{}", a);
        }
    }
}
