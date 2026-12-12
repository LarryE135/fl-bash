//! Black-box regressions: output alone does not reveal an unintended write.
use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

struct Work(PathBuf);

impl Work {
    fn new() -> Self {
        static ID: AtomicUsize = AtomicUsize::new(0);
        let name = format!(
            "flash-compat-{}-{}",
            std::process::id(),
            ID.fetch_add(1, Ordering::Relaxed)
        );
        let path = std::env::temp_dir().join(name);
        fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn check(&self, args: &[&str], status: i32, stdout: &str) -> Output {
        let out = Command::new(env!("CARGO_BIN_EXE_flash-sh"))
            .args(args)
            .env_remove("FLASH_SH_APPLET")
            .current_dir(&self.0)
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(status), "{args:?}: {out:?}");
        assert_eq!(out.stdout, stdout.as_bytes(), "{args:?}: {out:?}");
        out
    }
}

impl Drop for Work {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn noexec_checks_syntax_without_expansion_or_side_effects() {
    let w = Work::new();
    let script = "printf x > marker; echo $(echo bad)";
    fs::write(w.0.join("case.sh"), script).unwrap();
    w.check(&["-n", "case.sh"], 0, "");
    w.check(&["-nc", script], 0, "");
    w.check(&["-c", "-n", script], 0, "");
    w.check(&["-n", "-c", "if then"], 2, "");
    w.check(&["-o", "no_such_option", "case.sh"], 2, "");
    w.check(&["-O", "no_such_option", "case.sh"], 2, "");
    w.check(
        &[
            "-c",
            "trap 'echo bad' EXIT; echo before; set -n && echo x > marker",
        ],
        0,
        "before\n",
    );
    assert!(!w.0.join("marker").exists());
    fs::write(
        w.0.join("-file"),
        "echo $0:$#:$1; set -- *.missing; echo $#",
    )
    .unwrap();
    w.check(
        &["-O", "nullglob", "--", "-file", "a b"],
        0,
        "-file:1:a b\n0\n",
    );
    w.check(&["-c", "--", "echo $0:$1", "name", "arg"], 0, "name:arg\n");
}

#[test]
fn redirect_requires_exactly_one_field_before_opening() {
    let w = Work::new();
    let original = w.0.join("a b");
    fs::write(&original, "original").unwrap();
    for s in [
        "v='a b'; echo wrong > $v",
        "v='a b'; echo wrong >> $v",
        "v='a b'; read x < $v",
        "v='a b'; x=$(<$v)",
        "v=''; echo wrong > $v",
        "set -- a b; echo wrong > \"$@\"",
        "echo wrong > {a,b}",
        "shopt -s nullglob; echo wrong > *.missing",
    ] {
        let o = w.check(&["-c", s], 1, "");
        assert!(
            String::from_utf8_lossy(&o.stderr).contains("ambiguous redirect"),
            "{s}: {o:?}"
        );
        assert_eq!(fs::read(&original).unwrap(), b"original");
        assert_eq!(fs::read_dir(&w.0).unwrap().count(), 1);
    }
    w.check(
        &["-c", "v='a b'; echo yes > \"$v\"; echo $(<\"$v\")"],
        0,
        "yes\n",
    );
    w.check(
        &[
            "-c",
            ": > a.log; echo yes > *.log; : > b.log; echo no > *.log",
        ],
        1,
        "",
    );
    assert_eq!(fs::read(w.0.join("a.log")).unwrap(), b"yes\n");
    assert_eq!(fs::read(w.0.join("b.log")).unwrap(), b"");
    w.check(
        &[
            "-c",
            "i=0; echo yes > f$((++i)); echo $i; read x <<< 'a b'; echo \"$x\"",
        ],
        0,
        "1\na b\n",
    );
}

#[test]
fn errexit_and_err_apply_at_the_right_boundary() {
    let w = Work::new();
    for s in [
        "set -e; shopt -s inherit_errexit; x=$(false; echo bad > marker)",
        "set -eo posix; x=$(false; echo bad > marker)",
        "set -e; { false; echo bad > marker; } & wait $!",
        "set -e; printf bad >&-; echo bad > marker",
        "set -e; echo bad >&-; echo bad > marker",
        "set -e; { :; } > missing/file; echo bad > marker",
        "set -e; (false && echo bad); echo bad > marker",
    ] {
        w.check(&["-c", s], 1, "");
        assert!(!w.0.join("marker").exists(), "{s}");
    }
    w.check(&["-c", "set -e; x=$(false; echo ok); echo $x"], 0, "ok\n");
    w.check(
        &[
            "-c",
            "set -e; trap 'echo err' ERR; { false && :; }; echo ok",
        ],
        0,
        "ok\n",
    );
    w.check(
        &[
            "-c",
            "set -E; trap 'echo err:$?' ERR; x=$(false); echo x=$x:$?",
        ],
        0,
        "err:1\nx=err:1:1\n",
    );
    w.check(
        &[
            "-c",
            "echo $BASH_SUBSHELL; (echo $BASH_SUBSHELL:$(echo $BASH_SUBSHELL))",
        ],
        0,
        "0\n1:2\n",
    );
}

#[test]
fn read_counts_characters_and_preserves_unconsumed_input() {
    let w = Work::new();
    fs::write(w.0.join("data"), "中é🌲Z\n").unwrap();
    for flag in ["-n", "-N"] {
        let s = format!("{{ read -r {flag}3 a; echo \"$?:$a\"; cat; }} < data");
        w.check(&["-c", &s], 0, "0:中é🌲\nZ\n");
        let s = format!("printf '中文x' | {{ read -r {flag}1 a; echo \"$?:$a\"; cat; }}");
        w.check(&["-c", &s], 0, "0:中\n文x");
        let s = format!("printf ab | {{ read -r {flag}3 x; echo \"$?:$x\"; }}");
        w.check(&["-c", &s], 0, "1:ab\n");
    }
    w.check(
        &["-c", "printf 'a\\nb' | { read -n3 x; echo $?:$x; cat; }"],
        0,
        "0:a\nb",
    );
    w.check(
        &["-c", "printf 'a\\nb' | { read -N3 x; echo \"$?:$x\"; }"],
        0,
        "0:a\nb\n",
    );
    w.check(
        &["-c", "printf 'abc' | { read -N0 x; echo $?:$x; cat; }"],
        0,
        "0:\nabc",
    );
}

#[test]
fn variable_and_argument_boundaries() {
    let w = Work::new();
    for (script, expected) in [
        (
            "v=one; declare -n r=v; unset -n r; echo $v:${r-none}",
            "one:none\n",
        ),
        (
            "set -- -ab; getopts ab o; OPTIND=1; getopts ab o; echo $o; getopts ab o; echo $o",
            "a\nb\n",
        ),
        (
            "a=([3]=x); [[ -v a ]]; echo $?; [[ -v a[@] ]]; echo $?",
            "1\n0\n",
        ),
        (
            "set -- a; set -- \"${@:2}\"; echo $#; a=(x); set -- \"${a[@]:2}\"; echo $#",
            "0\n0\n",
        ),
        (
            "declare -A a=(one 1 'a b' 2 odd); echo \"${a[one]}:${a[a b]}:${a[odd]+set}\"",
            "1:2:set\n",
        ),
        (
            "declare -A a=([x]=1 [y]=2); a+=([z]=3); echo ${a[x]}:${a[z]}",
            "1:3\n",
        ),
        (
            "v=ab; shopt -u patsub_replacement; echo \"${v//b/[&]}\"",
            "a[&]\n",
        ),
        ("printf '中%n:%s' n xyz; echo :$n", "中:xyz:3\n"),
        ("v=$(printf 'a\\0b\\n'); echo $v", "ab\n"),
    ] {
        w.check(&["-c", script], 0, expected);
    }
}

#[test]
fn tracing_uses_the_callers_descriptor_and_pipeline_status_is_dense() {
    let w = Work::new();
    let o = w.check(
        &[
            "-c",
            "exec 5>trace; BASH_XTRACEFD=5; PS4='T '; set -x; echo ok 2>err; set +x",
        ],
        0,
        "ok\n",
    );
    assert!(o.stderr.is_empty());
    assert_eq!(fs::read(w.0.join("err")).unwrap(), b"");
    assert_eq!(
        fs::read(w.0.join("trace")).unwrap(),
        b"T echo ok\nT set +x\n"
    );
    w.check(&["-c", "PIPESTATUS=([3]=0); echo \"${PIPESTATUS[@]}\"; false | true; echo \"${PIPESTATUS[@]}\""], 0, "0\n1 0\n");
}

#[test]
fn grep_record_boundaries_and_shared_input() {
    let w = Work::new();
    w.check(
        &["-c", r"printf 'a\nb\na\n' >f; { grep -m1 -A1 a; cat; } <f"],
        0,
        "a\nb\nb\na\n",
    );
    w.check(
        &[
            "-c",
            r"printf 'a\nb\n' >f; { grep -cm0 a; echo $?; cat; } <f",
        ],
        0,
        "1\na\nb\n",
    );
    w.check(
        &["-c", r"printf 'ab\ncd\0x\0ab\ncd' | grep -zob 'b.c' >o"],
        0,
        "",
    );
    assert_eq!(fs::read(w.0.join("o")).unwrap(), b"1:b\nc\x009:b\nc\0");
    w.check(
        &["-c", r"printf 'a\0x\0' >f; grep -zZHn x f"],
        0,
        "f\x002:x\0",
    );
    w.check(&["-c", ": >p; echo hi | grep -f p"], 1, "");
    // The matched record and following context both straddle a 64 KiB refill.
    for sep in [0, b'\n'] {
        let mut data = vec![b'a'; 65535];
        data.extend_from_slice(&[b'X', sep]);
        let tail = data.len();
        data.extend(vec![b'b'; 65537]);
        data.extend_from_slice(&[sep, b'c', sep]);
        fs::write(w.0.join("f"), &data).unwrap();
        let z = if sep == 0 { "-z" } else { "" };
        let s = format!("{{ grep {z} -m1 -A1 X >matched; cat >rest; }} <f");
        w.check(&["-c", &s], 0, "");
        assert_eq!(
            fs::read(w.0.join("matched")).unwrap(),
            &data[..data.len() - 2]
        );
        assert_eq!(fs::read(w.0.join("rest")).unwrap(), &data[tail..]);
    }
}

#[test]
fn sed_zero_range_closes_once_per_input() {
    let w = Work::new();
    w.check(
        &[
            "-c",
            r"printf 'a\nb\nc\n' >a; printf 'b\nc\n' >b; sed -sn '0,/b/p' a b",
        ],
        0,
        "a\nb\nb\n",
    );
    w.check(
        &["-c", r"printf 'a\nb\nc\n' | sed -n '0,/a/!p'"],
        0,
        "b\nc\n",
    );
    w.check(&["-c", "sed -n '0,2p' </dev/null"], 1, "");
}

#[test]
fn version_and_compound_key_order() {
    let w = Work::new();
    w.check(
        &[
            "-c",
            r"printf '%s\n' x..a x..0 x...a x... x.. x.1 | sort -V",
        ],
        0,
        "x.1\nx..\nx...\nx...a\nx..0\nx..a\n",
    );
    w.check(
        &["-c", r"printf '%s\n' pkg10 pkg0002 pkg0000 pkg1 lib4 lib03 pkg4294967296 pkg4294967295 pkg123456789012345678901234567890 pkg.abc9 pkg.abc10 pkg.abc9~rc pkg2.tar.gz pkg2.tar.xz pkg2~beta | sort -V"],
        0,
        "lib03\nlib4\npkg.abc9~rc\npkg.abc9\npkg.abc10\npkg0000\npkg1\npkg2~beta\npkg0002\npkg2.tar.gz\npkg2.tar.xz\npkg10\npkg4294967295\npkg4294967296\npkg123456789012345678901234567890\n",
    );
    w.check(
        &[
            "-c",
            r"printf '%s\n' v1.2 v1.02 v1.10 v1.2~rc v1.1 | sort -V",
        ],
        0,
        "v1.1\nv1.2~rc\nv1.02\nv1.2\nv1.10\n",
    );
    w.check(
        &[
            "-c",
            r"printf 'b 1 Z\na 1 Z\nz 0 A\nb 1 A\n' | sort -uk2,2n -k3,3",
        ],
        0,
        "z 0 A\nb 1 A\nb 1 Z\n",
    );
    w.check(&["-c", r"printf 'b 1\na 1\n' | sort -Ck2,2n"], 1, "");
}

#[test]
fn mapfile_callback_sees_previous_writes_and_real_descriptor() {
    let w = Work::new();
    w.check(&["-c", r#"cb(){ read -r v; echo "$1:$2:$v:${a[*]}"; }; printf 'a\nb\nc\nd\n' >f; mapfile -tc1 -C cb a <f; echo "${a[*]}""#],
            0, "0:a:b:\n1:c:d:a\na c\n");
    w.check(&["-c", r#"cb(){ printf '[%s]\n' "$2"; }; printf '%s\n' "O'Brien" '$x' 'a b' | { mapfile -tn2 -c1 -C cb a; cat; }"#],
            0, "[O'Brien]\n[$x]\na b\n");
    w.check(
        &[
            "-c",
            r#"printf 'a\0\0b\0' | { mapfile -d '' a; printf '<%s>' "${a[@]}"; }"#,
        ],
        0,
        "<a><><b>",
    );
    w.check(&["-c", "mapfile -c0 a </dev/null"], 1, "");
    w.check(&["-c", "mapfile -Q </dev/null"], 2, "");
}

#[test]
fn functions_restore_flags_and_target_the_correct_binding() {
    let w = Work::new();
    w.check(&["-c", r#"g(){ local -; set +u; return 7; }; f(){ local -; set -u; local -; g; echo $?; [[ $- == *u* ]]; echo $?; shopt -s nullglob; }; f; [[ $- == *u* ]]; echo $?; shopt -q nullglob"#], 0, "7\n0\n1\n");
    w.check(
        &[
            "-c",
            r#"x=g; f(){ local x=l; declare -g x+="$x"; echo "$x"; }; f; echo "$x""#,
        ],
        0,
        "l\ngl\n",
    );
    w.check(&["-c", r#"declare -au a=(a b); a[1]+=c; a+=(d); echo "${a[*]}"; declare -l y; read -r y <<<TesT; echo "$y""#], 0, "A BC D\ntest\n");
    w.check(
        &["-c", r#"x=' hi '; printf '[%s]' ''$x $x'' $x""$x"#],
        0,
        "[][hi][hi][][hi][][hi]",
    );
}

#[test]
fn wait_consumes_a_job_once_but_remembers_its_status() {
    let w = Work::new();
    w.check(&["-c", r#"(exit 7) & p=$!; wait -np who "$p"; rc=$?; [[ $who == "$p" ]]; echo "$rc:$?"; wait "$p"; echo $?; wait -np who; echo "$?:${who-none}"; jobs; wait; wait "$p""#], 127, "7:0\n7\n127:none\n");
    w.check(
        &[
            "-c",
            r#"(exit 3) & p=$!; (wait "$p"; echo sub=$?); wait "$p"; echo main=$?"#,
        ],
        0,
        "sub=127\nmain=3\n",
    );
}

#[test]
fn job_views_do_not_transfer_wait_ownership() {
    let w = Work::new();
    w.check(&["-c", r#"(sleep 0.15; exit 6) & p=$!; [[ $(jobs -p) == "$p" ]]; echo $?; jobs -p | wc -l; (jobs -p); wait "$p"; echo $?"#], 0, "0\n1\n6\n");
    let result = Command::new(env!("CARGO_BIN_EXE_flash-sh"))
        .env("FLASH_SH_NO_INPROC", "1")
        .args(["-c", r"printf 'x\nx\ny\n' | sed -n '/x/,/x/p'"])
        .current_dir(&w.0)
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    assert_eq!(result.stdout, b"x\nx\n");
}

#[test]
fn nameref_reads_and_writes_the_addressed_element() {
    let w = Work::new();
    w.check(&["-c", r##"a=(A B C); declare -n p='a[-1]'; echo "$p:${#p}"; p=new; echo "${a[*]}"; unset p; echo "${a[*]}:x$p""##], 0, "C:1\nA B new\nA B:xB\n");
    w.check(&["-c", r##"declare -n p='a[4]'; echo "${p-missing}"; : "${p:=set}"; echo "${!a[*]}:$p:${a[4]}:${!p}""##], 0, "missing\n4:set:set:a[4]\n");
    w.check(&["-c", r##"a=(a b c); i=1; declare -n p='a[i]'; echo "$p"; ((i++)); p+=D; echo "${a[*]}:$p:${!p}""##], 0, "b\na b cD:cD:a[i]\n");
    w.check(&["-c", r##"a=(a b); declare -n p='a[1]'; declare -n q=p; echo "$q:${!q}"; printf -v q '%s' hello; echo "${a[*]}"; read -r p <<<world; echo "${a[*]}"; unset q; echo "${a[*]}:${p-absent}""##], 0, "b:a[1]\na hello\na world\na:absent\n");
    w.check(
        &[
            "-c",
            r##"a=(a 8); declare -n p='a[1]'; echo $((p+1)); ((p++)); echo "${a[*]}:$p""##,
        ],
        0,
        "9\na 9:9\n",
    );
    w.check(&["-c", r##"declare -A a=([red]=A [blue]=B); key=red; declare -n p='a[$key]'; echo "$p"; key=blue; p+=Z; echo "$p"; unset p; echo "${a[blue]-removed}:${a[red]}""##], 0, "A\nBZ\nremoved:A\n");
    w.check(
        &[
            "-c",
            r##"a=(one two three); declare -n r='a[1]'; readonly -a a; r=bad; echo fail"##,
        ],
        1,
        "",
    );
    w.check(&["-c", r##"a=(u v); declare -n r='a[1]'; f(){ local a=(x y); r+=Z; echo "$r:${a[*]}"; }; f; echo "$r:${a[*]}""##], 0, "yZ:x yZ\nv:u v\n");
    w.check(
        &[
            "-c",
            r##"a=(abc def); declare -n p='a[1]'; p[0]=no; echo BAD"##,
        ],
        1,
        "",
    );
}

#[test]
fn list_references_and_unset_preserve_array_state() {
    let w = Work::new();
    w.check(
        &[
            "-c",
            r##"a=(X 'Y Z' ''); declare -n p='a[@]'; printf '<%s>\n' "$p"; echo "${#p}:${!p}""##,
        ],
        0,
        "<X>\n<Y Z>\n<>\n3:a[@]\n",
    );
    w.check(
        &[
            "-c",
            r##"a=(); declare -n p='a[@]'; set -- "$p"; echo "$#""##,
        ],
        0,
        "0\n",
    );
    w.check(
        &["-c", r##"f(){ echo func; }; f=x; unset f; f"##],
        0,
        "func\n",
    );
    w.check(
        &["-c", r##"g(){ echo func; }; unset -v g; g"##],
        0,
        "func\n",
    );
    w.check(
        &[
            "-c",
            r##"f(){ local a; a[3]=x; echo "${!a[*]}:${a[*]}"; }; f"##,
        ],
        0,
        "3:x\n",
    );
    w.check(&["-c", r##"set -u; declare -a a; echo "${#a[@]}""##], 1, "");
    w.check(
        &[
            "-c",
            r##"set -u; a=(a); unset 'a[@]'; declare -p a; echo "${#a[@]}""##,
        ],
        0,
        "declare -a a=()\n0\n",
    );
}

#[test]
fn applet_inputs_and_temporary_assignments_are_scoped() {
    let w = Work::new();
    w.check(
        &["-c", r"printf 'a\nb\n' > f; printf 'x\ny\n' | cat -- f - f; cat -n f"],
        0,
        "a\nb\nx\ny\na\nb\n     1\ta\n     2\tb\n",
    );
    w.check(
        &["-c", r#"v=parent; unset w; f(){ echo "$v:$w"; }; v=one w=two f; echo "$v:${w-none}""#],
        0,
        "one:two\nparent:none\n",
    );
    w.check(&["-c", "word=hello exec printenv word"], 0, "hello\n");
    w.check(&["-c", "head -c 33 /dev/zero > f; wc -c < f"], 0, "33\n");
    let out = Command::new(env!("CARGO_BIN_EXE_flash-sh"))
        .env("FLASH_SH_NO_INPROC", "1")
        .args(["-c", "wc -l /dev/null; head -v -c0 /dev/null"])
        .current_dir(&w.0)
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    assert_eq!(out.stdout, b"0 /dev/null\n==> /dev/null <==\n");
}

#[test]
fn zero_counts_and_failed_opens_preserve_stream_boundaries() {
    let w = Work::new();
    w.check(&["-c", r"printf 'abc\n' > f; { tail -n0; cat; } < f; tail -c0 missing"], 0, "abc\n");
    w.check(&["-c", "head -n0 ."], 0, "");
    w.check(&["-c", "head -n0 missing"], 1, "");
    w.check(&["-c", "head -n1 missing f"], 1, "==> f <==\nabc\n");
    w.check(&["-c", "tail -n1 missing f"], 1, "==> f <==\nabc\n");
    w.check(&["-c", "wc -l ."], 1, "0 .\n");
    w.check(&["-c", "wc -l missing"], 1, "");
    w.check(&["-c", "printf hi | wc -lc -"], 0, "      0       2 -\n");
}
