//! Round 9 shell behavior and stability through the command-line and standby entry points.
use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

struct Work(PathBuf);

impl Work {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!("flash-core-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
        fs::create_dir(&dir).unwrap();
        Self(dir)
    }

    fn shell(&self) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_flash-sh"));
        c.current_dir(&self.0).env("LC_ALL", "C.UTF-8");
        for k in ["FLASH_SH_NO_INPROC", "FLASH_SH_APPLET", "FLASH_SH_ENCODED", "BASH_ENV", "TMPDIR", "POSIXLY_CORRECT"] {
            c.env_remove(k);
        }
        c
    }

    fn run(&self, script: &str, rc: i32) -> Output {
        let out = self.shell().args(["-c", script]).output().unwrap();
        assert_eq!(out.status.code(), Some(rc), "{script}: {out:?}");
        out
    }

    #[cfg(windows)]
    fn standby(&self, cwd: &str, script: &str, env: &[(&str, &str)]) -> Output {
        use std::io::Write;
        use std::process::Stdio;
        fn field(buf: &mut Vec<u8>, value: &str) {
            buf.extend_from_slice(&(value.len() as u32).to_le_bytes());
            buf.extend_from_slice(value.as_bytes());
        }
        let mut frame = b"FSH1".to_vec();
        frame.extend_from_slice(&5000u64.to_le_bytes());
        field(&mut frame, cwd);
        field(&mut frame, script);
        frame.extend_from_slice(&(env.len() as u32).to_le_bytes());
        for (key, value) in env {
            field(&mut frame, key);
            field(&mut frame, value);
        }
        let mut child = self.shell().arg("--standby").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
        child.stdin.take().unwrap().write_all(&frame).unwrap();
        child.wait_with_output().unwrap()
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
fn substring_clamps_huge_lengths() {
    let w = Work::new();
    w.check(r#"s=abcdef; x=${s:1:9223372036854775807}; echo "$x:${s:2:9223372036854775807}"
LC_ALL=C; echo "${s:1:9223372036854775807}"
s=hello; echo "${s[@]:0:1}${s[*]:1:1}""#, "bcdef:cdef\nbcdef\nhe\n");
    let out = w.shell().args(["-c", "echo ${0:1:9223372036854775807}", "abc"]).output().unwrap();
    assert_eq!(out.stdout, b"bc\n");
}

#[test]
fn deep_extglobs_and_unknown_fnmatch_classes() {
    let w = Work::new();
    let p = format!("{}x{}", "@(".repeat(5000), ")".repeat(5000));
    w.check(&format!("p='{p}'; echo hi | {{ [[ x == $p ]]; echo $?; }}"), "1\n");
    w.check("s=$(printf '%01000d' 0); [[ $s == +(0) ]] && echo ok", "ok\n");
    w.check("touch x; find . -name '[![:word:]]' -o -name '[![:ascii:]]'", "");
}

#[test]
fn pipeline_fallback_never_replays_writes_or_diagnostics() {
    let w = Work::new();
    w.check(r#"echo hi | awk '{print "LOG" >> "f"; print}' | tac
x=$(echo hi | awk '{print "LOG" >> "f"; print}' | head -n -0)
echo "$x"; cat f"#, "hi\nhi\nLOG\nLOG\n");
    for cmd in ["x=$(echo hi | grep --badopt | head -n -1)", "printf '%d' bad | tac"] {
        let out = w.run(cmd, 0);
        assert_eq!(String::from_utf8_lossy(&out.stderr).lines().count(), 1, "{out:?}");
    }
}

#[test]
fn declarations_expand_before_binding() {
    Work::new().check(r#"x=outer; f(){ local x="$x" y="$x" IFS="$IFS" PATH="$PATH:extra"; echo "$x $y ${PATH##*:}"; }; f
a=old; declare a=new b="$a"; echo "$a $b"
a=old; typeset a=new b="$a"; echo "$a $b"
a=old; export a=new b="$a"; echo "$a $b"
a=old; readonly a=new b="$a"; echo "$a $b"
q=old; declare -a q=(new) r=("$q"); echo "$q $r"
g=G; f(){ local g=L; declare -g g+="$g"; }; f; echo "$g""#,
        "outer outer extra\nnew old\nnew old\nnew old\nnew old\nnew old\nGL\n");
}

#[test]
fn conditional_arithmetic_does_not_create_skipped_variables() {
    Work::new().check(r#"unset y z q; for ((i=0;i<3;i++)); do ((0 && (y=1))); ((1 || z++)); ((1 ? 2 : q++)); done
echo "${y-unset} ${z-unset} ${q-unset}""#, "unset unset unset\n");
}

#[test]
fn source_search_and_posix_errors() {
    let w = Work::new();
    let out = w.run("mkdir d; echo 'echo path' >d/lib; echo 'echo cwd' >lib; PATH=d; . lib; PATH=none; source lib; set -o posix; . lib; echo bad", 1);
    assert_eq!(out.stdout, b"path\ncwd\n");
    assert!(w.run("set -o posix; eval 'if'; echo bad", 2).stdout.is_empty());
    w.check(":\neval 'echo $LINENO\necho $LINENO'", "2\n3\n");
}

#[test]
fn extglob_is_scoped_and_case_observes_current_option() {
    let w = Work::new();
    w.check(r#"(shopt -s extglob)
shopt -s failglob; p='@(foo|bar)'; echo $p
eval 'echo @(foo|bar)' 2>/dev/null; echo $?
shopt -s extglob
f(){ case foo in @(foo|bar)) echo yes;; *) echo no;; esac; }; f
shopt -u extglob; f
case foo in $p) echo bad;; *) echo ok;; esac
[[ foo == $p ]] && echo cond"#, "@(foo|bar)\n2\nyes\nno\nok\ncond\n");
}

#[test]
fn command_substitution_clears_errexit() {
    Work::new().check(r#"set -e; a=$(echo "$-"); b=$(printf '%s' "$-"); [[ $a$b != *e* ]] && echo cleared
shopt -s inherit_errexit; a=$(echo "$-"); [[ $a == *e* ]] && echo inherited"#, "cleared\ninherited\n");
}

#[test]
fn assignments_return_converted_values() {
    Work::new().check(r#"declare -i ix; declare -u ux; declare -l lx; declare -Au m
echo "${ix:=2+3} ${ux:=hello} ${lx:=WORLD} ${m[k]:=yes}""#, "5 HELLO world YES\n");
}

#[test]
fn associative_keys_and_compound_updates() {
    Work::new().check(r#"v=old; declare -A v; echo "${v[0]}"
v=([k]=a [k]+=b); echo "${v[k]}"; v=([k]=a [k]+=b); echo "${v[k]}"
declare -A m; m['a b']=20; ((m['a b']+=1)); k='a]b'; ((m[$k]+=2))
echo "${m[a b]} ${m[$k]}"; k=key; m[key]=3; shopt -s assoc_expand_once; [[ -v 'm[$k]' ]] && echo set"#, "old\nb\nbb\n21 2\nset\n");
}

#[test]
fn nounset_lengths_and_attributes() {
    let w = Work::new();
    let out = w.run("(set -u; x=hello; echo ${#x[@]}\necho after); echo $?", 0);
    assert_eq!(out.stdout, b"1\n"); assert!(!out.stderr.is_empty());
    for op in ["${u@a}", "${u@A}"] {
        assert!(!w.run(&format!("unset u; set -u; echo {op}; echo bad"), 1).stderr.is_empty());
    }
}

#[test]
fn prompt_expands_once_and_empty_patterns_match_once() {
    Work::new().check(r#"x=WORLD; p='\$x'; q='${x:-FB}:$((1+2))'; echo "${p@P} ${q@P}"
unset x; echo "${q@P}"; e=; shopt -s extglob; pat='*(a)'; echo "<${e//*/Z}> <${e//$pat/Z}> <${e//?/Z}>""#,
        "$x WORLD:3\nFB:3\n<Z> <Z> <>\n");
}

#[test]
fn nested_traps_and_failed_exec() {
    Work::new().check(r#"trap 'echo HI' USR1; trap '' USR2; ( (trap -p USR1) ); trap -P USR1
shopt -s execfail; (exec missing_program_942; echo bad) 2>/dev/null; echo $?"#,
        "trap -- 'echo HI' SIGUSR1\necho HI\n127\n");
}

#[test]
fn escaped_unicode_and_raw_bytes_are_distinct() {
    Work::new().check(r#"IFS=$'\x80'; v=$'\U0010FF80'; read -r -a a <<< "$v"; printf '<%s>' $v "${a[@]}"
x=${v%$'\x80'}; printf '<%s><%s>' "$x" "${v//?/Z}"
v+=$'\x80'; printf '<%s>' "${v/$'\x80'/Y}"
IFS=$'\U0010FF80'; v=$'\U0010FFFF'; printf '<%s>' $v
v=$'a\U0010FF80b'; read -r -a a <<< "$v"; printf '<%s>' $v "${a[@]}""#,
        "<\u{10ff80}><\u{10ff80}><\u{10ff80}><Z><\u{10ff80}Y><\u{10ffff}><a><b><a><b>");
}

#[test]
fn applet_context_only_uses_exports() {
    let w = Work::new();
    let src = r#"unset LC_ALL LC_NUMERIC LC_CTYPE POSIXLY_CORRECT DU_BLOCK_SIZE BLOCK_SIZE BLOCKSIZE
export LANG=C.UTF-8; echo hi > f; LC_NUMERIC=de_DE.UTF-8; LC_CTYPE=C; POSIXLY_CORRECT=1
DU_BLOCK_SIZE=1; du -s f; unset DU_BLOCK_SIZE; BLOCK_SIZE=1; du -s f; unset BLOCK_SIZE; BLOCKSIZE=1; du -s f
printf 'caf茅\n' | cut -c1-4; seq 1 0.5 2; dirname a/b -z; printf 'a\xc2\xa0b\n' | wc -w"#;
    let normal = w.run(src, 0);
    let external = w.shell().env("FLASH_SH_NO_INPROC", "1").args(["-c", src]).output().unwrap();
    assert!(external.status.success(), "{external:?}");
    assert_eq!(normal.stdout, external.stdout);
}

#[test]
fn observed_pipe_status_uses_real_streams() {
    let w = Work::new();
    fs::write(w.0.join("huge"), "abc\n".repeat(300_000)).unwrap();
    w.check(r#"b=$(cat huge); echo "$b" | head -n 1; echo "${PIPESTATUS[*]}""#, "abc\n141 0\n");
    w.check(r#"v=PIPE; v+=STATUS; cat huge | grep -q abc; eval 'echo "${'"$v"'[*]}"'"#, "141 0\n");
    w.check(r#"v=PIPE; v+='STATUS[0]'; sort huge | head -n 1; echo "${!v}""#, "abc\n141\n");
}

#[test]
fn array_append_limit_and_cmp_fds() {
    let w = Work::new();
    for src in ["a[9223372036854775807]=x; a+=(y)", "a=([9223372036854775807]=x y)", "declare -ai a; a[9223372036854775807]=1; a+=(2)"] {
        assert!(String::from_utf8_lossy(&w.run(src, 1).stderr).contains("bad array subscript"));
    }
    w.check("echo hi >f; exec 3<f 12<f; cmp /dev/fd/3 /dev/fd/12; echo $?", "0\n");
}

#[test]
fn dynamic_variables_and_shell_flags() {
    let w = Work::new();
    w.check(r#"echo "${!LINEN*} ${!RANDO*}"; declare -p FUNCNAME RANDOM LINENO >/dev/null; echo $?
( unset RANDOM SECONDS; echo "${RANDOM-no} ${SECONDS-no}"; RANDOM=42 SECONDS=42; echo "$RANDOM $SECONDS" )
[[ -v RANDOM && -v SECONDS ]] && echo parent
prfx_a=g; f(){ local prfx_a; echo "${!prfx_*}"; }; f
set -o physical; [[ $- == *P* ]] && echo physical; set +P; [[ $- != *P* ]] && echo logical"#,
        "LINENO RANDOM\n0\nno no\n42 42\nparent\nprfx_a\nphysical\nlogical\n");
    let out = w.run("shopt -s shift_verbose; shift; echo $?; builtin -z; echo $?; declare -a a=(); declare +a a; echo $?; declare -A m; declare +A m; echo $?", 0);
    assert_eq!(out.stdout, b"1\n2\n1\n1\n");
    assert!(String::from_utf8_lossy(&out.stderr).contains("shift count out of range"));
}

#[cfg(windows)]
#[test]
fn applet_children_and_shebang_keep_literal_args() {
    let w = Work::new();
    w.check(r#"echo c | command awk '/c/ {print}'; echo c | timeout 5 awk '/c/ {print}'; echo c | env sed -n '/c/p'
echo x | command nl -s /c/x; command cygpath -u //c; command find . -maxdepth 0 -printf '/c/x\n'"#, "c\nc\nc\n     1/c/xx\n//c\n/c/x\n");
    for interp in ["/bin/sh", "/usr/bin/env bash"] {
        fs::write(w.0.join("script"), format!("#!{interp}\nprintf '%s%s' \"$1\" \"$V\"\n")).unwrap();
        assert_eq!(w.run(r"V=$'\xff' ./script $'\x80'", 0).stdout, [0x80, 0xff]);
    }
}

#[cfg(windows)]
#[test]
fn junction_trailing_separator_and_physical_pwd() {
    let w = Work::new();
    fs::create_dir(w.0.join("real")).unwrap();
    let mk = Command::new("cmd").args(["/d", "/c", "mklink", "/J", "alias", "real"]).current_dir(&w.0).output().unwrap();
    assert!(mk.status.success(), "{mk:?}");
    w.check(r#"test -L alias && echo link; test -L alias/ || echo slash; test -h 'alias\' || echo backslash
set -P; cd alias; basename "$(pwd)"; basename "$PWD""#, "link\nslash\nbackslash\nreal\nreal\n");
}

#[cfg(windows)]
#[test]
fn scoped_temp_roots_and_unset_parent_environment() {
    let w = Work::new();
    let root = w.0.join("custom");
    fs::create_dir(&root).unwrap();
    let expected = w.run("realpath custom", 0).stdout;
    for key in ["TMPDIR", "TEMP", "TMP"] {
        let out = w.run(&format!("{key}=$PWD/custom realpath /tmp"), 0);
        assert_eq!(out.stdout, expected, "{key}");
        let child = w.shell().env("FLASH_SH_NO_INPROC", "1")
            .args(["-c", &format!("{key}=$PWD/custom realpath /tmp")]).output().unwrap();
        assert_eq!(child.stdout, expected, "{key} child");
    }
    let out = w.shell().env("TMPDIR", &root).args(["-c", "realpath /tmp; unset TMPDIR; mktemp -u"]).output().unwrap();
    assert!(out.status.success() && out.stdout.starts_with(&expected), "{out:?}");
    assert!(!String::from_utf8_lossy(&out.stdout[expected.len()..]).contains("custom"));
}

#[cfg(windows)]
#[test]
fn scoped_temp_paths_cover_background_and_group_redirects() {
    let w = Work::new();
    fs::create_dir(w.0.join("sub")).unwrap();
    fs::write(w.0.join("read.cmd"), "@type \"%~1\"\r\n").unwrap();
    fs::write(w.0.join("input"), b"data\n").unwrap();
    let root = w.0.to_str().unwrap();
    let system = std::env::var("SystemRoot").unwrap();
    let env = [("TMP", root), ("TEMP", root), ("TMPDIR", root), ("SystemRoot", system.as_str())];
    for key in ["TMPDIR", "TEMP", "TMP"] {
        let script = format!(r#"set -e
export {key}="$PWD/sub"
cat </tmp/probe
cat </tmp/probe & wait "$!"
./read.cmd /tmp/probe & wait "$!"
cat input >/tmp/probe & wait "$!"
(echo group) >>/tmp/probe & wait "$!"
echo pipeline | (cat) >>/tmp/probe
cat /tmp/probe & wait "$!""#);
        for standby in [false, true] {
            fs::write(w.0.join("probe"), b"root\0keep\r\n").unwrap();
            fs::write(w.0.join("sub/probe"), b"sub\n").unwrap();
            let out = if standby {
                w.standby(root, &script, &env)
            } else {
                w.shell().envs(env).args(["--timeout", "5", "-c", &script]).output().unwrap()
            };
            assert!(out.status.success() && out.stderr.is_empty(), "{key} {standby}: {out:?}");
            assert_eq!(fs::read(w.0.join("probe")).unwrap(), b"root\0keep\r\n", "{key} {standby}");
            assert_eq!(fs::read(w.0.join("sub/probe")).unwrap(), b"data\ngroup\npipeline\n", "{key} {standby}");
            let prefix = if standby { "FSHR" } else { "" };
            assert_eq!(out.stdout, format!("{prefix}sub\nsub\nsub\ndata\ngroup\npipeline\n").as_bytes(), "{key} {standby}");
        }
    }
}

#[cfg(windows)]
#[test]
fn standby_resolves_verbatim_and_frame_temp_directories() {
    let w = Work::new();
    let path = w.0.to_string_lossy();
    let verbatim = PathBuf::from(format!(r"\\?\{path}\sib. "));
    fs::create_dir(w.0.join("sib")).unwrap();
    fs::create_dir(&verbatim).unwrap();
    fs::write(verbatim.join("marker"), "exact").unwrap();
    fs::write(w.0.join("sib/marker"), "plain").unwrap();
    for (cwd, expected) in [(format!(r"{path}\sib. "), "exact"), ("/tmp/sib".to_owned(), "plain")] {
        let out = w.standby(&cwd, "cat marker", &[("TMPDIR", &path)]);
        assert!(out.status.success(), "{out:?}");
        assert_eq!(out.stdout, format!("FSHR{expected}").as_bytes(), "{out:?}");
    }
}
