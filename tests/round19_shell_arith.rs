//! Round 19 shell execution, arithmetic, parsing and job display regressions.
use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

struct Work(PathBuf);

impl Work {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "flash-r19-shell-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&dir).unwrap();
        Self(dir)
    }

    fn run(&self, script: &str, status: i32, stdout: &str) -> String {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_flash-sh"));
        cmd.current_dir(&self.0)
            .env("LC_ALL", "C.UTF-8")
            .args(["--timeout", "10", "-c", script]);
        for key in [
            "BASH_ENV",
            "BASHOPTS",
            "SHELLOPTS",
            "POSIXLY_CORRECT",
            "FLASH_SH_NO_INPROC",
            "FLASH_SH_APPLET",
        ] {
            cmd.env_remove(key);
        }
        let out = cmd.output().unwrap();
        assert_eq!(out.status.code(), Some(status), "{script}: {out:?}");
        assert_eq!(
            String::from_utf8_lossy(&out.stdout).replace("\r\n", "\n"),
            stdout,
            "{script}: {out:?}"
        );
        String::from_utf8(out.stderr).unwrap()
    }

    fn check(&self, script: &str, stdout: &str) {
        let err = self.run(script, 0, stdout);
        assert!(err.is_empty(), "{script}: {err}");
    }
}

impl Drop for Work {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn sort_fusion_respects_record_and_output_options() {
    let w = Work::new();
    fs::write(w.0.join("records"), b"b\n2\0a\n1\0c\n3\0").unwrap();
    fs::write(w.0.join("lines"), b"c\na\nb\n").unwrap();
    for opt in ["--z", "--zero", "--zero-terminated", "-z"] {
        w.check(&format!("sort {opt} records | head -n 1"), "a\n");
    }
    for opt in [
        "-o /dev/stdout",
        "-o /dev/fd/1",
        "-uo/dev/stdout",
        "--out=/dev/stdout",
        "--output=/dev/fd/1",
    ] {
        w.check(&format!("sort {opt} lines | head -n 1"), "a\n");
    }
    w.check("sort -- lines | head -n 1", "a\n");
}

#[test]
fn associative_metacharacters_survive_arithmetic_and_let() {
    let w = Work::new();
    for key in ["a]b", "a[b", "a\"b", "a'b", "a\\b", "a $k"] {
        let script = r#"declare -A m; k=KEY; m[$k]=10
echo $(( m["$k"] ))
(( m["$k"] += 2 ))
let 'm[$k]+=5'
let 'm["$k"]+=3'
echo "${m[$k]} (${!m[*]})"
(( m["$k"]++ ))
declare -n r=m; (( r["$k"] += 3 ))
echo "${m[$k]} ${#m[@]}""#
            .replace("KEY", &format!("'{}'", key.replace('\'', "'\\''")));
        w.check(&script, &format!("10\n20 ({key})\n24 1\n"));
    }
}

#[test]
fn negative_arithmetic_indices_warn_without_invalidating_the_expression() {
    let w = Work::new();
    let err = w.run(
        r#"a=(10 20)
echo $((a[-5]))
((a[-5]=9)); echo $?
echo $((a[-5]=9))
echo "$? ${a[*]} $((a[-1]))""#,
        0,
        "0\n0\n9\n0 10 20 20\n",
    );
    assert_eq!(err.matches("a: bad array subscript").count(), 3, "{err}");
}

#[test]
fn arithmetic_only_skips_space_tab_and_linefeed() {
    let w = Work::new();
    w.check("x=$(printf '1 +\\n\\t2'); echo $((x))", "3\n");
    for value in ["1\\r+2", "\\r5", "\\0135", "5\\014", "\u{a0}5"] {
        let err = w.run(&format!("x=$(printf '{value}'); echo $((x))"), 1, "");
        assert!(err.contains("syntax error"), "{value}: {err}");
    }
}

#[test]
fn arithmetic_warns_on_circular_nameref() {
    let err = Work::new().run("declare -n a=b b=a; echo $((a))", 0, "0\n");
    assert!(err.contains("warning: a: circular name reference"), "{err}");
}

#[test]
fn readonly_prefix_rejects_commands_but_calls_functions_with_original_binding() {
    let w = Work::new();
    let err = w.run(
        r#"readonly RO=orig
RO=bad printenv RO; echo ext:$?
RO=bad true; echo builtin:$?
RO=bad echo unwanted; echo echo:$?
f() { echo "F:$RO:$X"; return 7; }
RO=bad X=ok f; echo "fn:$?:$RO"
RO=bad printenv RO & wait $!; echo bg:$?"#,
        0,
        "ext:1\nbuiltin:0\nunwanted\necho:0\nF:orig:ok\nfn:7:orig\nbg:1\n",
    );
    assert_eq!(err.matches("RO: readonly variable").count(), 5, "{err}");
    let err = w.run("set -o posix; readonly RO=orig; RO=bad :; echo unwanted", 127, "");
    assert!(err.contains("RO: readonly variable"));
}

#[test]
fn prefix_attributes_are_temporary_and_visible_left_to_right() {
    Work::new().check(
        r#"X=foo; declare -i N=10; declare -u U=hi
X+=bar env | grep '^X='
N+=5 printenv N
N=2+3 printenv N
f() { echo "$X:$N:$U:$Y"; }
X+=_world N+=2 N+=3 U+=there Y=$N f
N+=6 printenv N & wait $!
echo "$X:$N:$U""#,
        "X=foobar\n15\n2+3\nfoo_world:123:HITHERE:123\n16\nfoo:10:HI\n",
    );
}

#[test]
fn double_quoted_literals_in_debug_and_jobs() {
    let w = Work::new();
    w.check(r#"trap 'echo "BC=[$BASH_COMMAND]"' DEBUG
echo "hello world"
a="x y"
echo "a=\"$a\" \$x \\""#, "BC=[echo \"hello world\"]\nhello world\nBC=[a=\"x y\"]\nBC=[echo \"a=\\\"$a\\\" \\$x \\\\\"]\na=\"x y\" $x \\\n");
    w.check(
        r#"sleep "0.2" & jobs | grep -o 'sleep "[^"]*"'; wait"#,
        "sleep \"0.2\"\n",
    );
}

#[test]
fn self_referential_local_does_not_rebind_caller_local() {
    let err = Work::new().run(
        r#"inner() { local -n target=$1; echo "local=$?"; target=CHANGED; }
outer() { local target=ORIG; inner target; echo "outer_target=$target"; }
outer"#,
        0,
        "local=0\nouter_target=ORIG\n",
    );
    assert!(err.contains("local: warning: target: circular name reference"), "{err}");
}

#[cfg(unix)]
#[test]
fn noclobber_rejects_dangling_and_regular_symlinks() {
    let w = Work::new();
    std::os::unix::fs::symlink("missing", w.0.join("dlink")).unwrap();
    let err = w.run("set -C; echo x > dlink", 1, "");
    assert!(err.contains("dlink: cannot overwrite existing file"), "{err}");
    assert!(!w.0.join("missing").exists());
    w.check("set -C; echo first > missing; echo ok > /dev/null", "");
    let err = w.run("set -C; echo second > dlink", 1, "");
    assert!(err.contains("cannot overwrite existing file"));
    assert_eq!(fs::read(w.0.join("missing")).unwrap(), b"first\n");
    w.check("set -C; echo forced >| dlink; cat missing", "forced\n");
}

#[test]
fn subshell_random_stream_is_independent_and_explicitly_reseedable() {
    Work::new().check(
        r#"RANDOM=42; a=$RANDOM; b=$RANDOM
RANDOM=42; ( :; echo $RANDOM ) >/dev/null
echo $((a == RANDOM))
RANDOM=42; pair=$(echo "$RANDOM $RANDOM")
[[ $pair != "$a $b" ]] && echo fresh
pair=$(RANDOM=42; echo "$RANDOM $RANDOM")
[[ $pair == "$a $b" ]] && echo seeded
echo $((a == RANDOM))"#,
        "1\nfresh\nseeded\n1\n",
    );
}

#[test]
fn invalid_timeformat_suppresses_partial_output_and_preserves_status() {
    let w = Work::new();
    for (command, status) in [("true", 0), ("false", 1)] {
        let err = w.run(&format!("TIMEFORMAT='discard %x'; time {command}"), status, "");
        assert!(err.contains("TIMEFORMAT: `x': invalid format character"), "{err}");
        assert!(!err.contains("discard"), "{err}");
    }
}

#[test]
fn multiline_arithmetic_and_command_substitution_line_numbers() {
    Work::new().check("((\n x=LINENO\n))\necho $x\ny=$(\n echo $LINENO\n)\necho $y:$LINENO\nz=$(echo $LINENO\n echo $LINENO)\necho \"$z\"",
        "3\n7:8\n10\n11\n");
}

#[test]
fn scalar_negative_parameter_subscript_aborts_only_the_command_line() {
    let w = Work::new();
    for arg in ["${s[-1]}", "${#s[-1]}", "s0=${s[0]} sm1=${s[-1]} len=${#s[-1]}"] {
        let script = format!("s=hello; echo \"{arg}\"");
        let (status, stdout, resumed) = if arg.contains("${#") {
            (1, "", "1:hello\n")
        } else {
            (0, "\n", "\n0:hello\n")
        };
        let err = w.run(&script, status, stdout);
        assert!(err.contains("s: bad array subscript"), "{err}");
        let err = w.run(&format!("{script}\necho $?:${{s[0]}}"), 0, resumed);
        assert!(err.contains("bad array subscript"));
    }
}
