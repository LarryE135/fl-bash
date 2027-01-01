//! Round 15/16 shell, builtin, expansion, and execution parity regressions.
use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

struct Work(PathBuf);

impl Work {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!("flash-r15-shell-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
        fs::create_dir(&dir).unwrap();
        Self(dir)
    }

    fn shell(&self) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_flash-sh"));
        c.current_dir(&self.0).env("LC_ALL", "C.UTF-8");
        for k in ["FLASH_SH_NO_INPROC", "FLASH_SH_APPLET", "FLASH_SH_ENCODED", "BASH_ENV", "TMPDIR", "POSIXLY_CORRECT", "BASHOPTS", "SHELLOPTS", "FLASH_SH_TEMP_OVERRIDE"] {
            c.env_remove(k);
        }
        c
    }

    fn run(&self, script: &str, rc: i32) -> Output {
        let out = self.shell().args(["--timeout", "15", "-c", script]).output().unwrap();
        assert_eq!(out.status.code(), Some(rc), "{script}: {out:?}");
        out
    }

    fn check(&self, script: &str, expected: &str) {
        let out = self.run(script, 0);
        assert!(out.stderr.is_empty(), "{script}: {out:?}");
        assert_eq!(String::from_utf8_lossy(&out.stdout), expected, "{script}");
    }
}

impl Drop for Work {
    fn drop(&mut self) { let _ = fs::remove_dir_all(&self.0); }
}


#[test]
fn numeric_ranges_never_truncate() {
    let w = Work::new();
    w.check(r#"printf 'x%.0s' {1..300000} | wc -c
s=$(printf 'x%.0s' {300000..1}); echo "${#s}"
printf '%s\n' "q"{00003..1..2}"z""#, "300000\n300000\nq00003z\nq00001z\n");
    let out = w.run("set -o pipefail; printf x {1..100000000} | wc -c", 1);
    assert_eq!(out.stdout, b"0\n");
    assert_eq!(String::from_utf8_lossy(&out.stderr).matches("brace expansion").count(), 1);
    for range in ["{1..100000000}", "\"x\"{2000001..1}", "{-9223372036854775808..9223372036854775807}"] {
        let out = w.run(&format!("printf x {range}"), 1);
        assert!(out.stdout.is_empty() && String::from_utf8_lossy(&out.stderr).contains("brace expansion"), "{out:?}");
    }
}

#[test]
fn short_writes_and_real_sigpipe() {
    let w = Work::new();
    for (consumer, expected) in [("head -n0", "0:0 0\n"), ("tail -n0", "0:0 0\n"), ("head -n bad", "1:0 1\n")] {
        let script = format!(r#"set -o pipefail
for i in {{1..20}}; do printf 'a\nb\nc\n' | {consumer}; echo "$?:${{PIPESTATUS[*]}}"; done"#);
        let out = w.run(&script, 0);
        assert_eq!(String::from_utf8_lossy(&out.stdout), expected.repeat(20));
    }
    w.check(r#"printf 'x\n' | head -n0; echo "${PIPESTATUS[*]}"
trap 'echo BAD' ERR
set -o pipefail; printf hi | head -n0; echo "${PIPESTATUS[*]}"
trap - ERR
echo hi >data
cat data | head -n0; echo "${PIPESTATUS[*]}"
sort data | head -n0; echo "${PIPESTATUS[*]}"
set -o pipefail; yes | head -n 1; echo "$?:${PIPESTATUS[*]}""#, "0 0\n0 0\n0 0\n0 0\ny\n141:141 0\n");
}

#[test]
fn posix_special_builtin_errors() {
    let w = Work::new();
    for (cmd, rc) in [("export 1x=2", 1), ("readonly 1x=2", 1), ("readonly r=1; unset r", 1),
        ("readonly r; export r=3", 1), ("unset -Z", 2), ("readonly -Z", 2), ("export -Z", 2),
        ("trap -Z", 2), ("shift hello", 2), ("times -Z", 2), ("exec -Z", 2), ("set -Z", 2),
        ("eval -Z", 2), ("return 3", 2), (". missing", 1), ("source -Z", 2)] {
        let out = w.run(&format!("set -o posix\n{cmd}\necho AFTER"), rc);
        assert!(out.stdout.is_empty() && !out.stderr.is_empty(), "{cmd}: {out:?}");
    }
    let out = w.run("set -o posix; shift 5; echo $?; eval false; echo $?; trap : BAD; echo $?", 0);
    assert_eq!(out.stdout, b"1\n1\n1\n");
    assert!(String::from_utf8_lossy(&out.stderr).contains("shift count out of range"));
}

#[test]
fn posix_options_and_reserved_functions() {
    let w = Work::new();
    let script = r#"echo "$POSIXLY_CORRECT"; shopt -q expand_aliases shift_verbose inherit_errexit; echo $?
alias hi='echo good'
hi
set +o posix; echo "${POSIXLY_CORRECT-unset}"
shopt -q expand_aliases; echo $?; shopt -q shift_verbose; echo $?; shopt -q inherit_errexit; echo $?"#;
    let expected = "y\n0\ngood\nunset\n1\n1\n0\n";
    w.check(&format!("set -o posix\n{script}"), expected);
    let out = w.shell().args(["--posix", "-c", script]).output().unwrap();
    assert_eq!(out.stdout, expected.as_bytes());
    for name in ["export", ":", "source"] {
        let out = w.run(&format!("set -o posix; {name}() {{ :; }}; echo AFTER"), 2);
        assert!(out.stdout.is_empty() && String::from_utf8_lossy(&out.stderr).contains("special builtin"));
    }
}

#[test]
fn path_sourced_file_and_source_options() {
    let w = Work::new();
    fs::create_dir(w.0.join("lib dir")).unwrap();
    fs::write(w.0.join("lib dir/lib.sh"), "echo \"$BASH_SOURCE:$1\"; . \"$(dirname \"$BASH_SOURCE\")/sibling\"\n").unwrap();
    fs::write(w.0.join("lib dir/sibling"), "echo sibling\n").unwrap();
    fs::write(w.0.join("here"), "echo \"$BASH_SOURCE\"\n").unwrap();
    w.check(r#"PATH="lib dir:$PATH"; . lib.sh first
source -p 'none:lib dir' -- lib.sh second
PATH=":$PATH"; . here
PATH="$PWD/lib dir:$PATH"; line=$(. lib.sh third); [[ $line == "$PWD/lib dir/lib.sh:third"* ]] && echo absolute"#,
        "lib dir/lib.sh:first\nsibling\nlib dir/lib.sh:second\nsibling\n./here\nabsolute\n");
    w.check("source -Z nope 2>/dev/null; echo $?; . -Z 2>/dev/null; echo $?", "2\n2\n");
}

#[test]
fn nested_source_positionals() {
    let w = Work::new();
    fs::write(w.0.join("outer"), ". ./inner\n").unwrap();
    fs::write(w.0.join("inner"), "set -- INNER\n").unwrap();
    let script = "set -- O1 O2; source ./outer A B; echo after:$#:$1:$2";
    w.check(script, "after:1:INNER:\n");
    fs::write(w.0.join("outer"), ". ./inner; set -- y; . ./inner\n").unwrap();
    fs::write(w.0.join("inner"), ":\n").unwrap();
    w.check(script, "after:2:O1:O2\n");
}

#[test]
fn read_substitution_uses_live_shell_descriptors() {
    let w = Work::new();
    fs::write(w.0.join("data"), "abc\n\n").unwrap();
    w.check(r#"exec 3<data 12<data 0<data
a=$(< /dev/fd/3); b=$(< /proc/self/fd/12); c=$(< /dev/stdin)
echo "$a:$b:$c""#, "abc:abc:abc\n");
    assert!(!w.run("a=$(< /dev/fd/7)", 1).stderr.is_empty());
}

#[test]
fn hash_records_external_lookups_and_quotes_paths() {
    let w = Work::new();
    let name = if cfg!(windows) { "tool.exe" } else { "tool" };
    fs::copy(env!("CARGO_BIN_EXE_flash-sh"), w.0.join(name)).unwrap();
    let out = w.run(r#"PATH="$PWD:$PATH"; tool -c :; hash -t tool; hash
hash -r; hash -p "/fake dir/my tool" mytool; hash -l"#, 0);
    assert!(out.stderr.is_empty(), "{out:?}");
    let stdout = String::from_utf8(out.stdout).unwrap();
    let path = stdout.lines().next().unwrap();
    assert!(path.ends_with(name), "{stdout}");
    assert_eq!(stdout, format!("{path}\nhits\tcommand\n   2\t{path}\nbuiltin hash -p '/fake dir/my tool' mytool\n"));
}

#[test]
fn exec_requires_an_external_command() {
    let w = Work::new();
    for cmd in ["cd .", "true", "echo hi", "printf hello"] {
        let out = w.run(&format!("PATH=/nonexistent; exec {cmd}; echo AFTER"), 127);
        assert!(out.stdout.is_empty());
        assert!(String::from_utf8_lossy(&out.stderr).contains(&format!("exec: {}: not found", cmd.split(' ').next().unwrap())));
    }
    w.check("exec >log; echo saved", "");
    assert_eq!(fs::read(w.0.join("log")).unwrap(), b"saved\n");
}

#[test]
fn dynamic_declarations_and_option_defaults() {
    let w = Work::new();
    w.check(r#"unset SHELLOPTS 2>/dev/null; echo $?; unset BASHOPTS 2>/dev/null; echo $?
shopt -q progcomp_alias; echo $?
alias xx='echo XX'; declare -p BASH_ALIASES
BASH_ALIASES[yy]='echo bye'; alias yy
set -o vi; set +o | grep ' vi$'; set -o emacs; set +o | grep -E ' (vi|emacs)$'"#,
        "1\n1\n1\ndeclare -A BASH_ALIASES=([xx]=\"echo XX\" )\nalias yy='echo bye'\nset -o vi\nset -o emacs\nset +o vi\n");
    let out = w.run("declare -p SHELLOPTS BASHOPTS", 0);
    let s = String::from_utf8(out.stdout).unwrap();
    assert!(s.starts_with("declare -r SHELLOPTS=\"") && s.contains("\ndeclare -r BASHOPTS=\""), "{s}");
}

#[test]
fn top_level_caller_and_empty_oldpwd() {
    let w = Work::new();
    fs::write(w.0.join("script"), "caller\n").unwrap();
    let out = w.shell().arg("script").output().unwrap();
    assert!(out.status.success() && out.stdout == b"0 NULL\n", "{out:?}");
    assert!(w.run("caller", 1).stdout.is_empty());
    w.check("root=$PWD; OLDPWD=; cd - && test \"$PWD\" = \"$root\" && echo same; unset OLDPWD; cd - 2>/dev/null; echo $?", "\nsame\n1\n");
}

#[test]
fn trace_assignment_and_handler_lines() {
    let w = Work::new();
    let out = w.run("set -x\nPS4='[L$LINENO] '\necho hi\nset +x", 0);
    assert_eq!(out.stderr, b"+ PS4='[L$LINENO] '\n[L3] echo hi\n[L4] set +x\n");
    w.check("set -E\nh() {\n echo $LINENO\n echo $LINENO\n}\ntrap h ERR\nfalse\ntrap 'echo $LINENO' ERR\nfalse\n:", "3\n4\n9\n");
    w.check("h() {\n echo $LINENO\n}\ntrap h DEBUG\n:", "2\n");
}

#[test]
fn disowned_jobs_are_waitable_by_pid_only() {
    Work::new().check(r#"sleep 0.2 & p=$!; jobs; disown; jobs; wait "$p"; echo $?
(exit 7) & p=$!; disown; wait "$p"; echo $?"#,
        "[1]+  Running                    sleep 0.2 &\n0\n7\n");
}

#[test]
fn aliases_expand_in_substitutions_on_the_same_line() {
    Work::new().check(r#"shopt -s expand_aliases; alias foo='echo ok'; echo "$(foo)" "`foo`"
alias foo='echo new'; echo "$(foo word | cat)" "`foo`""#, "ok ok\nnew word new\n");
}

#[test]
fn nameref_attributes_and_loop_rebinding() {
    let w = Work::new();
    w.check(r#"declare -ni bad=x 2>/dev/null; echo $?
declare -nu u=abc; declare -nl l=ABC; declare -nc c=abc; declare -p u l c
x=orig; a=A; b=B; declare -n r=x
for r in a b; do echo "$r"; done; declare -p r x
for r in 2; do echo BAD; done 2>/dev/null; echo "$?:$r""#,
        "1\ndeclare -nu u=\"ABC\"\ndeclare -nl l=\"abc\"\ndeclare -nc c=\"Abc\"\nA\nB\ndeclare -n r=\"b\"\ndeclare -- x=\"orig\"\n1:B\n");
}

#[test]
fn prompt_identity_and_job_count() {
    let out = Work::new().run(r#"v='\j|\#|\u|\h|\H'; echo "${v@P}"
USER=fake USERNAME=fake HOSTNAME=fake COMPUTERNAME=fake; echo "${v@P}"
sleep 0.3 & v='\j'; echo "${v@P}"; wait"#, 0);
    let s = String::from_utf8(out.stdout).unwrap();
    let lines: Vec<_> = s.lines().collect();
    assert_eq!(lines.len(), 3);
    assert_eq!(lines[0], lines[1]);
    assert!(lines[0].starts_with("0|1|") && !lines[0].contains("fake") && !lines[0].contains("||"), "{s}");
    assert_eq!(lines[2], "1");
}

#[test]
fn fatal_expansion_status_depends_on_the_entry_point() {
    let w = Work::new();
    for script in ["v=1\necho ${v@Z}", "set -o posix\nv=1\necho ${v@Z}", "set -o posix\nreadonly x=1\nx=2"] {
        let script = format!("{script}\necho AFTER\n");
        let out = w.run(&script, 127);
        assert!(out.stdout.is_empty() && !out.stderr.is_empty());
        fs::write(w.0.join("script"), script).unwrap();
        for stdin in [false, true] {
            let mut cmd = w.shell();
            if stdin { cmd.stdin(fs::File::open(w.0.join("script")).unwrap()); } else { cmd.arg("script"); }
            let out = cmd.output().unwrap();
            assert_eq!(out.status.code(), Some(1), "{out:?}");
            assert!(out.stdout.is_empty() && !out.stderr.is_empty());
        }
    }
}

#[test]
fn umask_copy_uses_original_permissions() {
    Work::new().check("umask 0027; umask u=g,o=u; umask; umask 022; umask g=u,o=g; umask -S",
        "0220\nu=rwx,g=rwx,o=rx\n");
}

#[cfg(windows)]
#[test]
fn scoped_windows_temp_matches_spawned_applets() {
    let w = Work::new();
    for d in ["one", "two", "three"] { fs::create_dir(w.0.join(d)).unwrap(); }
    let script = r#"set -e
f(){ realpath --relative-to=. /tmp; file=$(mktemp); test -f "$file"; realpath --relative-to=. "$(dirname "$file")"; rm "$file"; }
TEMP="$PWD/one" f
TMP="$PWD/two" sh -c 'realpath --relative-to=. /tmp'
export Temp="$PWD/three"; f
unset Temp TEMP
export Tmp="$PWD/one"; realpath --relative-to=. /tmp
export Tmpdir="$PWD/two"; realpath --relative-to=. /tmp
unset Tmp Tmpdir TEMP TMP TMPDIR
test "$(cygpath -w /tmp)" = "$(cygpath -w "$USERPROFILE")" && echo fallback"#;
    for child in [false, true] {
        let mut cmd = w.shell();
        if child { cmd.env("FLASH_SH_NO_INPROC", "1"); }
        let out = cmd.args(["-c", script]).output().unwrap();
        assert!(out.status.success() && out.stderr.is_empty(), "{out:?}");
        assert_eq!(out.stdout, b"one\none\ntwo\nthree\nthree\none\ntwo\nfallback\n");
    }
}
