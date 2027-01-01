//! Shell execution, expansion and Unix process regressions for round 18.
use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

struct Work(PathBuf);

impl Work {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "flash-r18-shell-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn shell(&self) -> Command {
        let mut cmd = Command::new(std::env::var_os("R18_FLASH_SH")
            .unwrap_or_else(|| env!("CARGO_BIN_EXE_flash-sh").into()));
        cmd.current_dir(&self.0).env("LC_ALL", "C.UTF-8").env("FLASH_SH_JQ", "builtin");
        for key in ["BASH_ENV", "FLASH_SH_NO_INPROC", "FLASH_SH_ENCODED", "FLASH_SH_APPLET",
                    "FLASH_SH_EXTRA_FDS", "POSIXLY_CORRECT", "SHELLOPTS", "BASHOPTS"] {
            cmd.env_remove(key);
        }
        cmd
    }

    #[track_caller]
    fn run(&self, script: &str, rc: i32) -> Output {
        let out = self.shell().args(["-c", script]).output().unwrap();
        assert_eq!(out.status.code(), Some(rc), "{script}: {out:?}");
        out
    }

    #[track_caller]
    fn check(&self, script: &str, expected: &[u8]) {
        let out = self.run(script, 0);
        assert!(out.stderr.is_empty(), "{script}: {out:?}");
        assert_eq!(out.stdout, expected, "{script}: {out:?}");
    }
}

impl Drop for Work {
    fn drop(&mut self) { let _ = fs::remove_dir_all(&self.0); }
}

#[test]
fn deep_jq_in_pipeline_worker() {
    let expr = vec!["1"; 500].join("+");
    Work::new().check(&format!("set -o pipefail; echo 1 | jq '{expr}' | cat"), b"500\n");
}

#[test]
fn bad_substitution_only_aborts_current_line() {
    let w = Work::new();
    for bad in ["${!1a}", "${}", "${#a:1}", "${x!}", "${a[]}"] {
        let line = format!("echo {bad}; echo BAD");
        let out = w.run(&line, 1);
        assert!(out.stdout.is_empty() && String::from_utf8_lossy(&out.stderr).contains("bad substitution"));
        let script = format!("{line}\necho AFTER\n");
        assert_eq!(w.run(&script, 0).stdout, b"AFTER\n");
        fs::write(w.0.join("script"), &script).unwrap();
        let file = w.shell().arg("script").output().unwrap();
        assert!(file.status.success() && file.stdout == b"AFTER\n", "{file:?}");
    }
    for script in ["set -o posix; echo ${!1a}", "v=1; echo ${v@Z}"] {
        assert!(w.run(&format!("{script}\necho BAD"), 127).stdout.is_empty());
    }
}

#[test]
fn small_writers_and_early_readers() {
    let w = Work::new();
    let script = r#"set -o pipefail
for i in {1..50}; do
    awk 'BEGIN{print 1; print 2}' | head -n0; echo "$?:${PIPESTATUS[*]}"
    printf 'a\nb\n' | sed 's/a/x/' | head -n0; echo "$?:${PIPESTATUS[*]}"
    printf 'a\nb\n' | tr a b | head -n0; echo "$?:${PIPESTATUS[*]}"
    seq 1 5 | false; echo "$?:${PIPESTATUS[*]}"
    seq 1 5 | head -n0; echo "$?:${PIPESTATUS[*]}"
done
printf '%65536s' x | :; echo "$?:${PIPESTATUS[*]}"
yes | head -n1; echo "$?:${PIPESTATUS[*]}""#;
    let expected = "0:0 0\n0:0 0 0\n0:0 0 0\n1:0 1\n0:0 0\n".repeat(50)
        + "0:0 0\ny\n141:141 0\n";
    for child in [false, true] {
        let mut cmd = w.shell();
        if child { cmd.env("FLASH_SH_NO_INPROC", "1"); }
        let out = cmd.args(["--timeout", "60", "-c", script]).output().unwrap();
        assert!(out.status.success() && out.stderr.is_empty(), "{child}: {out:?}");
        assert_eq!(String::from_utf8_lossy(&out.stdout), expected, "child={child}");
    }
}

#[test]
fn early_head_does_not_wait_for_sleeping_writer() {
    let w = Work::new();
    let start = Instant::now();
    w.check("(echo a; sleep 1; echo b) | head -n1", b"a\n");
    assert!(start.elapsed() < Duration::from_millis(900), "{:?}", start.elapsed());
}

#[test]
fn builtin_listings_round_trip_raw_bytes_and_literal_pua() {
    let w = Work::new();
    let pua = "\u{10ff7f}\u{10ff80}";
    let script = r#"v=$(printf '\377\200')'PUA'
declare -p v
saved=$(declare -p v); unset v; eval "$saved"; echo "$v"
export v; export -p | grep -a '^declare -x v='
readonly v; readonly -p | grep -a '^declare -[rx]* v='
g(){ local l="$v"; local -p; }; g
trap "$v" USR1; trap -p USR1
eval "f(){ echo '$v'; }"
declare -f f; type f
saved=$(declare -f f); unset -f f; eval "$saved"; f"#.replace("PUA", pua);
    let out = w.run(&script, 0);
    let raw = [b"\xff\x80".as_slice(), pua.as_bytes()].concat();
    assert!(out.stderr.is_empty(), "{out:?}");
    assert_eq!(out.stdout.windows(raw.len()).filter(|s| *s == raw).count(), 9, "{out:?}");
    fs::create_dir(w.0.join(pua)).unwrap();
    let dirs = w.shell().args(["-c", r#"cd "$1"; dirs -l"#, "_", pua]).output().unwrap();
    assert!(dirs.stdout.ends_with(format!("{pua}\n").as_bytes()), "{dirs:?}");
}

#[cfg(unix)]
#[test]
fn raw_directory_and_command_paths() {
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::PermissionsExt;
    let w = Work::new();
    let name = std::ffi::OsStr::from_bytes(b"raw_\xff");
    let dir = w.0.join(name);
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("probe"), b"").unwrap();
    fs::set_permissions(dir.join("probe"), fs::Permissions::from_mode(0o755)).unwrap();
    let out = w.shell().args(["-c", r#"cd "$1"; dirs -l; PATH=$PWD; type -P probe"#, "_"])
        .arg(name).output().unwrap();
    assert!(out.status.success() && out.stdout.ends_with(b"raw_\xff/probe\n"), "{out:?}");
    assert!(out.stdout.windows(6).any(|s| s == b"raw_\xff\n"));
}

#[test]
fn background_stdin_defaults_and_overrides() {
    let w = Work::new();
    fs::write(w.0.join("data"), "parent\n").unwrap();
    let out = w.shell().args(["-c", r#"cat & wait
{ read x || echo empty; } & wait
( cat ) & wait
cat | cat & wait
read x; echo "$x"
cat <data & wait
cat <<<here & wait
exec 3<data; cat <&3 & wait
set -m; cat & wait"#]).stdin(fs::File::open(w.0.join("data")).unwrap()).output().unwrap();
    assert_eq!(out.stdout, b"empty\nparent\nparent\nhere\nparent\n", "{out:?}");
    assert!(out.status.success() && out.stderr.is_empty(), "{out:?}");
}

#[cfg(unix)]
#[test]
fn async_lists_ignore_int_and_quit() {
    Work::new().check(r#"/bin/sh -c 'kill -INT $$; kill -QUIT $$; echo child' & wait
{ kill -INT "$BASHPID"; kill -QUIT "$BASHPID"; echo group; } & wait
( /bin/sh -c 'kill -INT $$; kill -QUIT $$; echo nested' ) & wait
/bin/sh -c 'kill -INT $$; kill -QUIT $$; echo pipe' | cat & wait
"$BASH" -c 'trap "echo BAD" INT; trap - INT; kill -INT $$; kill -QUIT $$; echo self' & wait"#,
        b"child\ngroup\nnested\npipe\nself\n");
}

#[cfg(unix)]
#[test]
fn negative_pgid_follows_signal_specification() {
    let w = Work::new();
    for spec in ["-TERM", "-s TERM", "-n 15", "-15", "--"] {
        w.check(&format!(r#"sleep 3 & p=$!
kill -0 -"$p" && kill {spec} -"$p"
wait "$p"; echo $?"#), b"143\n");
    }
    w.check("kill -l TERM; kill -L 15", b"15\nTERM\n");
    assert!(!w.run("kill -BOGUS 123", 1).stderr.is_empty());
}

#[cfg(unix)]
#[test]
fn inherited_ignored_traps_are_visible_and_immutable() {
    use std::os::unix::process::CommandExt;
    let w = Work::new();
    let mut cmd = w.shell();
    // SAFETY: only async-signal-safe operations in the forked child.
    unsafe {
        cmd.pre_exec(|| {
            for sig in [libc::SIGTERM, libc::SIGQUIT, libc::SIGUSR1, libc::SIGPIPE] {
                libc::signal(sig, libc::SIG_IGN);
            }
            Ok(())
        });
    }
    let out = cmd.args(["-c", r#"trap 'echo BAD' TERM QUIT USR1 PIPE
trap -p TERM QUIT USR1 PIPE
trap - TERM QUIT USR1 PIPE
trap | grep -E 'SIG(TERM|QUIT|USR1|PIPE)$'
kill -TERM $$; kill -QUIT $$; kill -USR1 $$; kill -PIPE $$
trap '' USR2; kill -USR2 $$; echo survived"#]).output().unwrap();
    let expected = "trap -- '' SIGQUIT\ntrap -- '' SIGUSR1\ntrap -- '' SIGPIPE\ntrap -- '' SIGTERM\n";
    assert_eq!(String::from_utf8_lossy(&out.stdout), expected.repeat(2) + "survived\n", "{out:?}");
    assert!(out.status.success() && out.stderr.is_empty(), "{out:?}");
}

#[cfg(unix)]
#[test]
fn mkdir_symbolic_omitted_who() {
    use std::os::unix::fs::PermissionsExt;
    let w = Work::new();
    w.check("umask 0077; mkdir -m =rx a; mkdir -m +t b; umask 0022; mkdir -m +t c; mkdir -m =rwx d", b"");
    for (dir, mode) in [("a", 0o500), ("b", 0o1755), ("c", 0o1755), ("d", 0o755)] {
        assert_eq!(fs::metadata(w.0.join(dir)).unwrap().permissions().mode() & 0o7777, mode, "{dir}");
    }
}

#[test]
fn test_n_uses_subsecond_precision() {
    let w = Work::new();
    let file = fs::File::create(w.0.join("stamp")).unwrap();
    let base = std::time::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
    for (delta, expected) in [(100, b"0 0\n"), (0, b"1 1\n")] {
        file.set_times(fs::FileTimes::new().set_accessed(base).set_modified(base + Duration::from_nanos(delta))).unwrap();
        w.check(r#"test -N stamp; s=$?; [[ -N stamp ]]; echo "$s $?""#, expected);
    }
}

#[test]
fn runtime_aliases_only_in_command_substitutions() {
    let w = Work::new();
    w.check(r#"shopt -s expand_aliases; alias hi='echo OK' && echo $(hi)
if alias hi='echo IF'; then echo $(hi); fi
(alias a='echo SUB'; echo $(a))
{ alias c='echo GROUP' && echo $(c); }
alias z='echo OR' && false || echo $(z)
echo $(alias b='echo B'; echo $(b))
f() { :; echo "$(hi)"; }
f
alias ordinary='echo BAD'; ordinary 2>/dev/null || echo parsed"#,
        b"OK\nIF\nSUB\nGROUP\nOR\nB\nIF\nparsed\n");
}

#[test]
fn for_nameref_accepts_subscripts() {
    let w = Work::new();
    w.check(r#"declare -n r; arr=(1 2); for r in 'arr[0]' 'arr[1]'; do r=9; done
echo "${arr[@]}"
declare -A assoc; for r in 'assoc[key]'; do r=ok; done; echo "${assoc[key]}""#, b"9 9\nok\n");
    for bad in ["1bad", "a[unclosed"] {
        let out = w.run(&format!("declare -n r; for r in '{bad}'; do echo BAD; done"), 1);
        assert!(out.stdout.is_empty() && String::from_utf8_lossy(&out.stderr).contains("identifier"), "{out:?}");
    }
}

#[test]
fn disowned_status_survives_pruning_and_bare_wait() {
    Work::new().check(r#"for i in {1..300}; do (exit 7) & p=$!; disown; done
cat missing 2>/dev/null & q=$!; disown
sleep 0.1; jobs; wait; wait "$p"; echo $?; wait "$q"; echo $?"#, b"7\n1\n");
}
