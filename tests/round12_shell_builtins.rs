//! Shell behavior at the public command-line boundary.
use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

struct Work(PathBuf);

impl Work {
    fn new() -> Self {
        static SEQ: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "flash-3b-{}-{}", std::process::id(), SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&dir).unwrap();
        Self(dir)
    }

    fn shell(&self) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_flash-sh"));
        c.current_dir(&self.0).args(["--timeout", "10", "-c"]);
        for key in ["BASH_ENV", "BASHOPTS", "SHELLOPTS", "POSIXLY_CORRECT", "FLASH_SH_NO_INPROC",
                    "FLASH_SH_APPLET", "FLASH_SH_ENCODED", "GREP_COLOR", "GREP_COLORS", "TZ"] {
            c.env_remove(key);
        }
        c
    }

    fn run(&self, script: &str, code: i32) -> Output {
        let out = self.shell().arg(script).output().unwrap();
        assert_eq!(out.status.code(), Some(code), "{script}\n{out:?}");
        out
    }

    fn check(&self, script: &str, expected: &str) {
        let out = self.run(script, 0);
        assert_eq!(String::from_utf8_lossy(&out.stdout), expected, "{script}\n{out:?}");
        assert!(out.stderr.is_empty(), "{out:?}");
    }
}

impl Drop for Work {
    fn drop(&mut self) { let _ = fs::remove_dir_all(&self.0); }
}

#[test]
fn background_test_nested_expressions_fail_cleanly() {
    let w = Work::new();
    let out = w.run(r#"a=(); for ((i=0;i<8100;i++)); do a+=('('); done
test "${a[@]}" x & wait $!"#, 2);
    assert!(String::from_utf8_lossy(&out.stderr).contains("nesting"));
    w.check(r#"a=(); for ((i=0;i<8100;i++)); do a+=('!'); done; [ "${a[@]}" x ] & wait $!"#, "");
    w.run(&format!("[[ {} x ]] & wait", "! ".repeat(8100)), 2);
}

#[test]
fn proc_self_descriptors_are_virtual() {
    Work::new().check(r#"exec 4>out; echo A >/proc/self/fd/4; exec 4>&-
exec 3<out; test -e /proc/self/fd/3 && read x </proc/self/fd/3; echo "$x"
printf 'echo sourced\n' >script; exec 5<script; . /proc/self/fd/5"#, "A\nsourced\n");
}

#[test]
fn source_bom_and_debug_inheritance() {
    let w = Work::new();
    fs::write(w.0.join("lib"), "\u{feff}echo loaded\n").unwrap();
    w.check(r#"trap 'echo D:$BASH_COMMAND' DEBUG; . ./lib; trap - DEBUG
set -T; trap 'echo D:$BASH_COMMAND' DEBUG; source ./lib; trap - DEBUG"#,
        "D:. ./lib\nloaded\nD:trap - DEBUG\nD:source ./lib\nD:echo loaded\nloaded\nD:trap - DEBUG\n");
}

#[test]
fn associative_keys_are_not_reparsed() {
    Work::new().check(r#"declare -A a
for opt in -s -u; do
  shopt "$opt" assoc_expand_once
  for k in "'" '"' '\' ']' '[' 'x][y' '$var' 'a b'; do
    a[$k]=v
    [[ -v a[$k] ]] || exit 3
    [[ -v "a[$k]" ]] || exit 4
    [[ -v 'a[$k]' ]] || exit 5
  done
done; echo ok"#, "ok\n");
}

#[test]
fn trap_command_source_and_trace_attributes() {
    let w = Work::new();
    w.check(r#"trap 'echo "ERR:$BASH_COMMAND"' ERR
trap 'echo "EXIT:$BASH_COMMAND"' EXIT
false; [[ x == y ]]; (( 0 )); export FOO=ok"#,
        "ERR:false\nERR:[[ x == y ]]\nERR:(( 0 ))\nEXIT:export FOO=ok\n");
    w.check(r#"f(){ echo body; }; declare -ft f; declare -t v=x; declare -p v
trap 'echo "D:$BASH_COMMAND"' DEBUG; f; trap - DEBUG"#,
        "declare -t v=\"x\"\nD:f\nD:f\nD:echo body\nbody\nD:trap - DEBUG\n");
}

#[test]
fn nameref_targets_declaring_frame() {
    Work::new().check(r#"outer(){ local x=outer; local -n r=x; inner; echo "$x"; }
inner(){ local x=inner; r=changed; echo "$x"; }; outer"#, "inner\nchanged\n");
}

#[test]
fn quoted_array_append_keeps_empty_fields_and_sparse_order() {
    Work::new().check(r#"a=(); b=(); set --; a+=("$@"); a+=("${b[@]}"); echo "${#a[@]}"
set -- '' 'x y'; b[10]=z; b[2]=''; a+=("$@"); a+=("${b[@]}"); a+=("${a[@]}")
printf '<%s>' "${a[@]}""#, "0\n<><x y><><z><><x y><><z>");
}

#[test]
fn escaped_nul_and_readonly_reply() {
    Work::new().check(r#"printf 'a\\\0b\0' | { read -d '' v; echo "$?:${#v}:$v"; }
printf 'a\\\0b\0' | { read -n4 -d '' v; echo "$?:${#v}:$v"; }
readonly REPLY; read 2>/dev/null <<< 'a\b'; echo $?"#, "0:2:ab\n0:2:ab\n1\n");
}

#[test]
fn posix_special_builtin_failures_stop_execution() {
    let w = Work::new();
    for (code, cmd) in [(127, "readonly x=1; x=2"), (1, "readonly x=1; readonly x=2"), (2, "set -z")] {
        assert!(w.run(&format!("set -o posix; {cmd}; echo bad"), code).stdout.is_empty());
    }
    w.check(r#"set -o posix; export R12VAR=ok; readonly R12RO=ok
export -p | grep '^export R12VAR='; readonly -p | grep '^readonly R12RO='"#,
        "export R12VAR=\"ok\"\nreadonly R12RO=\"ok\"\n");
}

#[test]
fn special_array_assignments_change_shell_state() {
    Work::new().check(r#"BASH_ALIASES[hi]='echo works'; alias hi
mkdir a b; root=$PWD; pushd a >/dev/null; DIRSTACK[1]="$root/b"; popd >/dev/null
[[ $PWD == "$root/b" ]] && echo ok"#, "alias hi='echo works'\nok\n");
}

#[test]
fn pwd_flags_and_standard_search_path() {
    Work::new().check(r#"[[ $(pwd -LP) == "$(pwd -P)" ]] && echo physical
[[ $(pwd -PL --) == "$(pwd)" ]] && echo logical
pwd -z 2>/dev/null; echo $?
PATH=missing; command -pv cat; command -p cat <<< hi; echo "$PATH""#,
        "physical\nlogical\n2\ncat\nhi\nmissing\n");
}

#[test]
fn verbose_hash_and_test_options() {
    let w = Work::new();
    let out = w.run("set -v\ntest -o verbose && echo ok\nset +v\n", 0);
    assert_eq!(out.stderr, b"test -o verbose && echo ok\nset +v\n");
    assert_eq!(out.stdout, b"ok\n");
    w.check("set +h; set +o interactive-comments; set -mP; test -o hashall || echo nh; test -o interactive-comments || echo nc; test -o monitor && test -o physical && echo ok", "nh\nnc\nok\n");
    assert!(w.run("set -n && echo bad\nif then", 2).stdout.is_empty());
}

#[test]
fn formatting_echo_and_closed_stdout() {
    Work::new().check(r#"printf "%'d %'f %'.2g\n" 123 1.25 7.7
printf '%q\n' 'a,b^c'; POSIXLY_CORRECT=1; shopt -s xpg_echo; echo -n 'a\tb'
printf x >&- 2>/dev/null; echo $?"#, "123 1.250000 7.7\na\\,b\\^c\n-n a\tb\n1\n");
}

#[test]
fn ps4_depth_substitutions_and_descriptor_switch() {
    let w = Work::new();
    fs::write(w.0.join("lib"), "echo loaded\n").unwrap();
    let out = w.run(r#"exec 3>trace; PS4='+${FUNCNAME[0]:-main}:$(printf x) '
set -x; BASH_XTRACEFD=3; v=$(echo hello); eval 'echo ok'; . ./lib; set +x
BASH_XTRACEFD=9"#, 0);
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.starts_with("+main:x BASH_XTRACEFD=3\n") && err.contains("invalid value"), "{err}");
    let trace = fs::read_to_string(w.0.join("trace")).unwrap();
    for line in ["++main:x echo hello", "+main:x v=hello", "++main:x echo ok", "++main:x echo loaded"] {
        assert!(trace.lines().any(|s| s == line), "{trace}");
    }
}

#[test]
fn tilde_after_braces_and_nullable_extglobs() {
    Work::new().check(r#"HOME=/h; echo {{~,~/a},~/b} {,~}/sub; set +B; echo {~,~+} {~/a,~/b}
shopt -s extglob
touch .txt; echo *(a).txt ?(a).txt *.txt
[[ ~0 == "$PWD" ]] && echo cwd"#,
        "/h /h/a /h/b /sub /h/sub\n{~,~+} {~/a,~/b}\n.txt .txt *.txt\ncwd\n");
}

#[test]
fn completion_sources_prefix_suffix_and_status() {
    Work::new().check(r#"mkdir tmpd; touch tmpf; foo(){ :; }; alias myalias=:; myvar=value
compgen -W 'one "one two" three' -P '<' -S '>' on
compgen -A function fo; compgen -A alias myal; compgen -v myv; compgen -A builtin pri
compgen -A keyword wh; compgen -d tmp; compgen -f tmp; compgen -G 'tmpf*'
compgen -W abc missing; echo $?"#,
        "<one>\n<one two>\nfoo\nmyalias\nmyvar\nprintf\nwhile\ntmpd\ntmpd\ntmpf\ntmpf\n1\n");
}

#[test]
fn builtin_error_statuses() {
    Work::new().check(r#"for cmd in 'hash -d' 'hash -t' 'disown' 'jobs %100' 'wait bad' 'times -z' 'help missing_topic' 'dirs -lv'; do
  eval "$cmd" 2>/dev/null; echo $?
done; kill -l 0"#, "1\n1\n1\n1\n1\n2\n1\n2\nEXIT\n");
}

#[test]
fn exported_applet_settings_follow_the_shell() {
    let w = Work::new();
    let script = r#"export GREP_COLORS='mt=35:ne'; echo abc | grep --color=always b
export TZ=UTC-8; echo a >a; echo b >b; diff -u a b; :"#;
    let normal = w.run(script, 0);
    let child = w.shell().env("FLASH_SH_NO_INPROC", "1").arg(script.replace("echo a >a; echo b >b;", "")).output().unwrap();
    assert_eq!(normal.stdout, child.stdout);
    let text = String::from_utf8_lossy(&normal.stdout);
    assert!(text.contains("\x1b[35mb") && text.contains("+0800"), "{text}");
}

#[test]
fn nounset_funcname_length() {
    let out = Work::new().run(r#"set -u; echo "${#FUNCNAME[@]}""#, 1);
    assert!(String::from_utf8_lossy(&out.stderr).contains("unbound variable"));
}

#[cfg(windows)]
#[test]
fn windows_pathext_prefix_cache_and_empty_path() {
    let w = Work::new();
    fs::write(w.0.join("pick.cmd"), "@echo cmd\r\n").unwrap();
    fs::write(w.0.join("pick.bat"), "@echo bat\r\n").unwrap();
    w.check("export PATH=:$PATH; export PATHEXT=.CMD; pick; PATHEXT=.BAT pick; pick; export PATHEXT=.BAT; pick",
        "cmd\r\nbat\r\ncmd\r\nbat\r\n");
}

#[cfg(windows)]
#[test]
fn windows_child_path_home_and_case_folding() {
    let w = Work::new();
    fs::write(w.0.join("show.cmd"), "@echo %PATH%\r\n@echo %HOME%\r\n@if defined TEMP echo bad\r\n").unwrap();
    let out = w.shell().env("Temp", r"C:\Mixed").env("PathExt", ".CMD;.EXE")
        .arg(r#"echo "$TEMP:$PATHEXT"; unset TEMP; export PATH="/f/bin:C:/Windows/System32"; HOME=/f/home ./show.cmd"#)
        .output().unwrap();
    assert!(out.status.success(), "{out:?}");
    let text = String::from_utf8_lossy(&out.stdout).replace('\\', "/").to_lowercase();
    assert!(text.contains("c:/mixed:.cmd;.exe") && text.contains("f:/bin;c:/windows/system32")
        && text.contains("f:/home") && !text.contains("bad"), "{text}");
}

#[cfg(windows)]
#[test]
fn windows_explicit_shebang_and_bom() {
    let w = Work::new();
    fs::create_dir(w.0.join("private")).unwrap();
    fs::copy(env!("CARGO_BIN_EXE_flash-sh"), w.0.join("private/interp.exe")).unwrap();
    fs::write(w.0.join("script"), "\u{feff}#!./private/interp.exe\necho ok\n").unwrap();
    w.check("./script", "ok\n");
}

#[cfg(unix)]
#[test]
fn unix_streaming_and_enoexec_fallback() {
    use std::os::unix::fs::PermissionsExt;
    let w = Work::new();
    fs::write(w.0.join("plain"), "echo script:$1\n").unwrap();
    fs::set_permissions(w.0.join("plain"), fs::Permissions::from_mode(0o755)).unwrap();
    w.check("head -n 3 <(yes); ./plain arg", "y\ny\ny\nscript:arg\n");
}

#[cfg(unix)]
#[test]
fn unix_signals_and_limits_do_not_escape_subshells() {
    Work::new().check(r#"trap 'echo trapped' USR1; /bin/kill -USR1 $$
before=$(ulimit -Hn); (ulimit -Sn 64; ulimit -Hn 64; ulimit -Hn; /bin/sh -c 'ulimit -n')
[[ $(ulimit -Hn) == "$before" ]] && echo unchanged
(trap '' USR1; /bin/sh -c 'kill -USR1 $$; echo ignored')
trap '' USR1; (trap - USR1; /bin/sh -c 'kill -USR1 $$; echo bad'; echo $?)"#,
        "trapped\n64\n64\nunchanged\nignored\n138\n");
}

#[cfg(unix)]
#[test]
fn unix_standard_descriptors_really_close() {
    let w = Work::new();
    w.check(r#"/bin/sh -c 'for fd in 0 1 2; do [ ! -e /proc/self/fd/$fd ] || exit 7; done' <&- >&- 2>&-; echo $?"#, "0\n");
    let out = w.shell().env("FLASH_SH_NO_INPROC", "1").arg("cat <<< abc >&-; echo $?").output().unwrap();
    assert_eq!(out.stdout, b"1\n");
}
