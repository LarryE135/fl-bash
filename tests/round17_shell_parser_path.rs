//! Round 17 shell, parser and native Windows child-process regressions.
use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

struct Work(PathBuf);

impl Work {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!("flash-r17-shell-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
        fs::create_dir(&dir).unwrap();
        Self(dir)
    }

    fn shell(&self) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_flash-sh"));
        cmd.current_dir(&self.0).env("LC_ALL", "C.UTF-8").args(["--timeout", "10", "-c"]);
        for key in ["BASH_ENV", "BASHOPTS", "SHELLOPTS", "POSIXLY_CORRECT", "GLOBIGNORE", "TMPDIR",
                    "FLASH_SH_TEMP_OVERRIDE", "FLASH_SH_NO_INPROC", "FLASH_SH_APPLET", "FLASH_SH_ENCODED",
                    "MSYS_NO_PATHCONV", "MSYS2_ENV_CONV_EXCL", "MSYS2_ARG_CONV_EXCL"] {
            cmd.env_remove(key);
        }
        cmd
    }

    fn run(&self, script: &str, rc: i32) -> Output {
        let out = self.shell().arg(script).output().unwrap();
        assert_eq!(out.status.code(), Some(rc), "{script}: {out:?}");
        out
    }

    fn check(&self, script: &str, expected: &str) {
        let out = self.run(script, 0);
        assert!(out.stderr.is_empty(), "{script}: {out:?}");
        assert_eq!(String::from_utf8_lossy(&out.stdout).replace("\r\n", "\n"), expected, "{script}");
    }
}

impl Drop for Work {
    fn drop(&mut self) { let _ = fs::remove_dir_all(&self.0); }
}

#[test]
fn printf_v_fallback_expands_once() {
    let w = Work::new();
    let out = w.run(r#"readonly r=0; x='y++'; y=0; printf -v r '%s' $((x)); echo "rc=$? y=$y r=$r""#, 0);
    assert_eq!(out.stdout, b"rc=1 y=1 r=0\n");
    assert!(String::from_utf8_lossy(&out.stderr).contains("readonly"));
    for target in ["'a[0]'", "i", "upper", "RANDOM", "'map[key]'", "map", "v"] {
        for fmt in ["%d", "%s", "%q", "%b", "%z"] {
            let script = format!("declare -i i; declare -u upper; declare -A map; y=0; x='++y'; printf -v {target} '{fmt}' \"$((x))\"; echo $y");
            assert_eq!(w.run(&script, 0).stdout, b"1\n", "{script}");
        }
    }
    w.check(r#"y=0; printf -v 'a[0]' '%d' $((++y)); echo "$y:${a[0]}"
x='y++'; printf -v v '%s%s' $((x)) "$(echo tail)"; echo "$y:$v""#, "1:1\n2:1tail\n");
}

#[test]
fn arithmetic_underscore_and_last_argument() {
    Work::new().check(r#"(( _ = 5, y = _ )); echo "y=$y"
(( _ = 3 )); (( _++ )); (( z = _ )); echo "z=$z"
for ((_=0; _<2; _++)); do (( x = _ )); done
echo "x=$x"; : last; echo "$_"; : 9; echo $((_))"#, "y=5\nz=4\nx=1\nlast\n9\n");
}

#[test]
fn arithmetic_for_trace_and_header_line() {
    let w = Work::new();
    let out = w.run("set -x; for ((i=0; i<1; i++)); do (( s += i )); done; set +x", 0);
    assert_eq!(String::from_utf8_lossy(&out.stderr), "+ (( i=0 ))\n+ (( i<1 ))\n+ (( s += i ))\n+ (( i++ ))\n+ (( i<1 ))\n+ set +x\n");
    for body in ["(( x=i, n++ ))", "x=$i; ((n++))", "x=$i", "case $((i)) in *) ((x=i));; esac"] {
        w.check(&format!("for ((i=0;\n i<10;\n i+=LINENO)); do\n {body}\ndone\necho $i:$x"), "10:9\n");
    }
}

#[test]
fn arithmetic_deep_wrappers_and_signs() {
    let w = Work::new();
    for depth in [256, 1024, 2048] {
        w.check(&format!("{{ echo $(({}1{})) $(({}1)); }} & wait $!", "(".repeat(depth), ")".repeat(depth), "-".repeat(depth)), "1 1\n");
    }
    w.check("echo $((((1)+(2)))) $((((8-1)*2))) $((!~-1))", "3 14 1\n");
}

#[test]
fn length_in_arithmetic_uses_shell_locale() {
    Work::new().check(r#"s=é; echo $(( ${#s} ))
LC_ALL=C; echo "$(( ${#s} )):${#s}"; (( x = ${#s} )); echo $x"#, "1\n2:2\n2\n");
}

#[test]
fn optind_and_dynamic_appends() {
    Work::new().check(r#"OPTIND=1; OPTIND+=2; declare -p OPTIND; OPTIND=1+2; echo $OPTIND
SECONDS=5; SECONDS+=3; echo $SECONDS; SECONDS=5; SECONDS+="03"; echo $SECONDS
RANDOM=42; a=$RANDOM; RANDOM=42; RANDOM+=0; b=$RANDOM; echo $((a==b))
RANDOM=43; a=$RANDOM; RANDOM=42; RANDOM+=1; b=$RANDOM; echo $((a==b))
RANDOM+=1; c=$RANDOM; RANDOM=$((b+1)); echo $((c==RANDOM))"#,
        "declare -i OPTIND=\"3\"\n3\n53\n503\n1\n1\n1\n");
}

#[test]
fn empty_control_structures_preserve_pipeline_status() {
    let w = Work::new();
    for cmd in ["for ((i=0;i<0;i++)); do ((x=1)); done", "for ((i=0;i<0;i++)); do :; done",
                "for i in; do :; done", "case n in x) :;; esac"] {
        w.check(&format!("true | false; {cmd}; echo \"$? ${{PIPESTATUS[*]}}\""), "0 0 1\n");
    }
    w.check(r#"false; for ((i=0;i<0;i++)); do ((x=1)); done; echo "$? ${PIPESTATUS[*]}"
if false; then :; fi; echo "$? ${PIPESTATUS[*]}"
while false; do :; done; echo "$? ${PIPESTATUS[*]}""#, "0 1\n0 1\n0 1\n");
}

#[test]
fn ansi_c_invalid_scalars_and_control_quotes() {
    let w = Work::new();
    let src = r"printf %s $'a\uD800b\uDFFFc\U00110000d'";
    assert_eq!(w.run(src, 0).stdout, b"a\xed\xa0\x80b\xed\xbf\xbfc\xf4\x90\x80\x80d");
    assert_eq!(w.shell().env("LC_ALL", "C").arg(src).output().unwrap().stdout, br"a\uD800b\uDFFFc\U00110000d");
    w.check(r"printf %s $'abc\c' $'A\c\'B' $'abc\c\\\\' $'\c?' $'A\c\\B'", "abc\\cA\x1c'Babc\x1c\\\x7fA\x1cB");
}

#[test]
fn logical_tokens_across_continuations() {
    let w = Work::new();
    let src = r#"foo=bar; x=foo
echo $\
{foo} "$\
foo" $\
(echo SUB) $\
((1+2)) ${#\
foo} ${!\
x}
v\
ar\
=x; var2=old; var2\
+\
=plus; arr\
[1]\
=elem
echo "$var $var2 ${arr[1]}"
2\
>err; {v}\
>out echo ONE; echo AFTER"#;
    w.check(src, "bar bar SUB 3 3 bar\nx oldplus elem\nONE\nAFTER\n");
    assert!(w.0.join("err").is_file() && w.0.join("out").is_file());
}

#[test]
fn conditional_unary_operands_and_time_terminator() {
    let w = Work::new();
    for op in "abcdefghknoprstuvwxzGLNOSR".chars() {
        let out = w.run(&format!("[[ -{op} ]]; echo bad"), 2);
        assert!(out.stdout.is_empty() && !out.stderr.is_empty(), "{op}: {out:?}");
    }
    w.check("TIMEFORMAT=T; { time -- echo hi; time -p -- echo bye; } 2>/dev/null", "hi\nbye\n");
}

#[test]
fn byte_globs_and_globstar_pruning() {
    let w = Work::new();
    for name in ["a", "ab", "é", "éx", "中"] { fs::write(w.0.join(name), "").unwrap(); }
    w.check("LC_ALL=C; echo ?; echo ??; echo ???; echo [é]; shopt -s globstar; echo **/??", "a\nab é\néx 中\n[é]\nab é\n");
    w.check("LC_ALL=C; shopt -s extglob; p='@(é|abc)'; echo [é]?; echo $p", "é\né\n");
    let w = Work::new();
    fs::create_dir_all(w.0.join("a/b/c")).unwrap();
    for name in ["a/keep", "a/b/f1", "a/b/c/f2"] { fs::write(w.0.join(name), "").unwrap(); }
    w.check("shopt -s globstar; GLOBIGNORE='*/b/*'; echo **/*; echo **", "a a/b a/keep\na a/b a/keep\n");
}

#[test]
fn malformed_extglob_does_not_match_empty() {
    Work::new().check(r#"shopt -s extglob
p='*(a|b[)'; [[ '' == $p ]] || echo no; [[ a == $p ]] || echo no
[[ "$p" == $p && "x(a|b[)" != $p ]] && echo literal
p='[[:alpha:]]!([a)'; [[ a-c == $p ]] || echo no
v=bbb; p='*(éé[|a.A)'; echo "${v/$p/X}:${v//$p/X}""#, "no\nno\nliteral\nno\nbbb:bbb\n");
}

#[cfg(windows)]
#[test]
fn native_temp_paths_follow_fast_scalar_writes() {
    let w = Work::new();
    for name in ["Temp", "TMP", "TMPDIR", "TmpDir"] {
        w.check(&format!("printf -v {name} %s /c/example; cygpath -w /tmp"), "C:\\example\n");
    }
    w.check("unset TEMP; : ${TEMP:=/c/example}; cygpath -w /tmp", "C:\\example\n");
    for script in [
        "printf -v TEMP %s /c/example", "read -r TEMP <<< /c/example", "TEMP+=suffix",
        "s=/c/example; TEMP=${s%.none}", "TEMP=$((123))", "((TEMP=456))",
    ] {
        let src = format!("{script}; cygpath -w /tmp; cygpath -aw \"$TEMP\"");
        let out = w.run(&src, 0);
        let text = String::from_utf8(out.stdout).unwrap();
        let lines: Vec<_> = text.lines().collect();
        assert_eq!(lines.len(), 2, "{script}: {text}");
        assert_eq!(lines[0], lines[1], "{script}");
    }
}

#[cfg(windows)]
#[test]
fn native_child_environment_exclusions_and_attached_paths() {
    let w = Work::new();
    fs::write(w.0.join("show.cmd"), "@echo %FOO% %BAR%\r\n@set args=%*\r\n@echo %args:\"=%\r\n").unwrap();
    w.check(r#"MSYS2_ENV_CONV_EXCL='ZZ;FO' FOO=/c/a BAR=/c/b ./show.cmd /c/a:/d
MSYS2_ARG_CONV_EXCL=/c FOO=/c/a BAR=/c/b ./show.cmd /c/a
MSYS2_ENV_CONV_EXCL='*' FOO=/c/a BAR=/c/b ./show.cmd /d
MSYS_NO_PATHCONV=0 FOO=/c/a BAR=/c/b ./show.cmd /c/a
MSYS_NO_PATHCONV= FOO=/c/a BAR=/c/b ./show.cmd /c/a
FOO=/c/a:/d BAR=/c/b ./show.cmd -I/c/a -C/c/a -D/c/a -o/c/a @/c/a +/c/a X=/c/a FOO=/c/a:/d/b -I/c/a:/d/b
FOO=x BAR=y ./show.cmd /c /s /k http://example.com/c/a //c /c/src:/app"#,
        r"/c/a C:\b
C:\a;D:\
C:\a C:\b
/c/a
/c/a /c/b
/d
/c/a /c/b
/c/a
/c/a /c/b
/c/a
C:\a;D:\ C:\b
-IC:\a -CC:\a -DC:\a -oC:\a @C:\a +C:\a X=C:\a FOO=C:\a;D:\b -IC:\a;D:\b
x y
/c /s /k http://example.com/c/a /c /c/src:/app
");
    fs::write(w.0.join("paths.cmd"), "@echo %HOME% %PWD% %OLDPWD% %MSYS_TEST%\r\n").unwrap();
    w.check(r#"HOME=/c/h PWD=/c/p OLDPWD=/c/o MSYS_TEST=/c/m ./paths.cmd
export HOME=/c/h PWD=/c/p OLDPWD=/c/o MSYS_TEST=/c/m
MSYS2_ENV_CONV_EXCL='HOME;PWD' ./paths.cmd
MSYS_NO_PATHCONV= ./paths.cmd"#, r"C:\h C:\p C:\o C:\m
/c/h /c/p C:\o C:\m
/c/h /c/p /c/o /c/m
");
}

#[cfg(windows)]
#[test]
fn pathext_prefix_export_and_unset() {
    let w = Work::new();
    fs::write(w.0.join("choose.bat"), "@echo bat\r\n").unwrap();
    fs::write(w.0.join("choose.cmd"), "@echo cmd\r\n").unwrap();
    w.check(r#"export PATH="$PWD:$PATH"; unset PATHEXT
choose; PATHEXT=.CMD choose; choose; export PATHEXT=.CMD; choose; unset PATHEXT; choose"#,
        "bat\ncmd\nbat\ncmd\nbat\n");
}
