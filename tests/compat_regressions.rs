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

    fn write(&self, name: &str, content: &str) {
        fs::write(self.0.join(name), content).unwrap();
    }

    fn check(&self, args: &[&str], status: i32, stdout: &str) -> Output {
        self.check_env(args, &[], status, stdout)
    }

    fn check_env(
        &self,
        args: &[&str],
        envs: &[(&str, &str)],
        status: i32,
        stdout: &str,
    ) -> Output {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_flash-sh"));
        cmd.args(args)
            .env_remove("FLASH_SH_APPLET")
            .env("FLASH_SH_JQ", "builtin")
            .current_dir(&self.0);
        for (k, v) in envs {
            cmd.env(k, v);
        }
        let out = cmd.output().unwrap();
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
fn clustered_login_and_interactive_flags_are_accepted() {
    let w = Work::new();
    w.check(&["-lc", "echo ok"], 0, "ok\n");
    w.check(&["-ilc", "echo ok"], 0, "ok\n");
    w.check(&["-cl", "echo ok"], 0, "ok\n");
    w.check(&["-l", "-c", "echo ok"], 0, "ok\n");
    w.check(&["--login", "-c", "echo ok"], 0, "ok\n");
    w.check(&["-lc"], 2, "");
    w.check(&["-lc", "echo $0:$1", "runner", "arg"], 0, "runner:arg\n");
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

#[test]
fn noclobber_dynamic_fd_and_move_redirects() {
    let w = Work::new();
    w.check(&["-c", r#"printf old >keep; set -C; echo new &>keep; rc=$?; echo "$rc:$(cat keep)""#], 0, "1:old\n");
    w.check(&["-c", r#"printf old >keep; set -C; echo new >&keep; rc=$?; echo "$rc:$(cat keep)""#], 0, "1:old\n");
    w.check(&["-c", r#"printf old >keep; set -eC; echo new &>keep; echo bad >after"#], 1, "");
    assert!(!w.0.join("after").exists());
    w.check(&["-c", r#"exec {fd}>dyn; printf hello >&"$fd"; exec {fd}>&-; echo "end:$(cat dyn)""#], 0, "end:hello\n");
    w.check(&["-c", r#"printf keep >ro; readonly rfd; exec {rfd}>ro; echo "$?:$(cat ro)""#], 0, "1:\n");
    w.check(
        &["-c", r#"exec 4>log; { printf A >&5; printf B >&4; echo "status:$?"; } 5>&4-; printf C >&4; exec 4>&-; cat log"#],
        0,
        "status:1\nA",
    );
    w.check(&["-c", "n=0; cat <<A <<B\n$((++n))\nA\n$((++n))\nB\necho \"n=$n\""], 0, "2\nn=0\n");
    w.check(&["-c", "set -- 'a b' '' 'z'; IFS=:; cat <<E\n<$@>|<$*>|<${@}>|<${*}>\nE"], 0, "<a b  z>|<a b  z>|<a b  z>|<a b  z>\n");
}

#[test]
fn lastpipe_traps_source_and_getopts_control_flow() {
    let w = Work::new();
    w.check(&["-c", "shopt -s lastpipe; echo x | { read -r x; exit 7; }; echo wrong > marker"], 7, "");
    assert!(!w.0.join("marker").exists());
    w.check(&["-c", r#"shopt -s lastpipe; f(){ echo x | { read -r x; return 7; }; echo bad > marker; }; f; echo "$?:$x""#], 0, "7:x\n");
    assert!(!w.0.join("marker").exists());
    w.check(&["-c", r#"shopt -s lastpipe; for i in 1 2; do echo x | { read -r x; break; }; echo wrong; done; echo "$i:$x""#], 0, "1:x\n");
    w.check(&["-c", r#"shopt -s lastpipe; trap 'echo "exit:$?:$x"' EXIT; echo x | { read -r x; exit 9; }; echo bad"#], 9, "exit:9:x\n");
    w.check(&["-c", r#"f(){ local x=inner; trap 'echo "exit:$?:$x"' EXIT; exit 6; }; x=outer; f"#], 6, "exit:6:inner\n");
    w.check(&["-c", r#"set -o pipefail; trap 'echo "caught:$?:${PIPESTATUS[*]}"' ERR; false | true; echo "next:$?:${PIPESTATUS[*]}""#], 0, "caught:1:1 0\nnext:1:1 0\n");
    w.check(&["-c", r#"printf '%s\n' 'shift; set -- changed; return 7' > lib; set -- first second; . ./lib a b; echo "$?:$#:$1:$2""#], 0, "7:1:changed:\n");
    w.check(
        &["-c", r#"f(){ local OPTIND=1 opt; while getopts ':ab:' opt; do echo "$opt:${OPTARG--}:$OPTIND"; done; }; set -- -abfoo -- x; getopts ':ab:' opt; f -ba -a; getopts ':ab:' opt; echo "$opt:$OPTARG:$OPTIND""#],
        0,
        "b:a:2\na:-:3\nb:foo:2\n",
    );
}

#[test]
fn typed_arrays_compound_append_local_export_and_expansion() {
    let w = Work::new();
    w.check(&["-c", r#"declare -A m=([k]=A); m+=([k]+=B [next]=C); echo "${m[k]}:${m[next]-missing}:${#m[@]}""#], 0, "AB:C:2\n");
    w.check(&["-c", r#"declare -A m=([k]=A); m+=([k]+= [next]=C); echo "${m[k]}:${m[next]-missing}:${#m[@]}""#], 0, "A:C:2\n");
    w.check(&["-c", r#"declare -A m=([k]=A); m+=([k]+='two words' ['other key']='more words'); echo "${m[k]}|${m[other key]-missing}|${#m[@]}""#], 0, "Atwo words|more words|2\n");
    w.check(&["-c", r#"declare -ai n=(10); n[0]+=2; n+=(4+5); echo "${n[*]}""#], 0, "12 9\n");
    w.check(&["-c", r#"declare -Ai m; k='my key'; m[$k]=1+2; m[$k]+=4; printf -v 'm[other]' '%s' '4*3'; echo "${m[$k]}:${m[other]}""#], 0, "7:12\n");
    w.check(&["-c", r#"declare -i a=1; read -r a <<< '2+3'; echo "$?:$a"; printf -v a '%s' '4+1'; echo "$?:$a""#], 0, "0:5\n0:5\n");
    w.check(&["-c", r#"declare -Au m=([k]=abc); m+=([j]=xy); m[k]+=y; echo "${m[k]}:${m[j]}""#], 0, "ABCY:XY\n");
    w.check(&["-c", r#"a=(X Y); a+=([0]+=A [2]=Z); echo "${!a[*]}:${a[*]}""#], 0, "0 1 2:XA Y Z\n");
    w.check(&["-c", r#"declare -A m=([one]=A); key=one; [[ -v 'm[$key]' ]]; echo "$?"; test -v 'm[$key]'; echo "$?""#], 0, "0\n0\n");
    w.check(&["-c", r#"x=global; a=(A B); f(){ local -I x a; echo "$x:${a[*]}"; x=inner; a[0]=q; }; f; echo "$x:${a[*]}""#], 0, "global:A B\nglobal:A B\n");
    w.check(&["-c", r#"export val=outer; f(){ local val=inner; printenv val; export -n val; printenv val; echo "rc=$?"; }; f; printenv val"#], 0, "inner\nouter\nrc=0\nouter\n");
    w.check(&["-c", r#"set --; printf '<%s>\n' "${@+yes}" "${*+yes}"; a=(); b=("${a[@]/x/y}" "${a[@]#z}" "${a[@]^^}" "${!__no_var_@}" "${!__no_var_*}"); echo "${#b[@]}""#], 0, "<>\n1\n");
    w.check(&["-c", r#"v=ab; r='[&]'; printf '<%s>\n' "${v//?/$r}" "${v//?/"$r"}" "${v//?/\&}" "${v//?/'&'}""#], 0, "<[a][b]>\n<[&][&]>\n<&&>\n<&&>\n");
    w.check(&["-c", r#"shopt -s extglob; s='abca'; printf '<%s>\n' "${s//?(a)/X}" "${s//*(a)/X}" "${s//+(a)/X}""#], 0, "<XXbXcX>\n<XXbXcX>\n<XbcX>\n");
    w.check(&["-c", r#"s='abcdefgh'; i=0; echo "${s:i++:i+1}:$i"; echo "${s: (i==1?2:3):2}""#], 0, "ab:1\ncd\n");
}

#[test]
fn read_nul_and_applet_edge_regressions() {
    let w = Work::new();
    w.check(&["-c", r#"printf 'a\0b\nc' | { IFS= read -r -n2 x; echo "$?:<$x>"; cat; }"#], 0, "0:<ab>\n\nc");
    w.check(&["-c", r#"printf 'a\0b\0c\0d\0' | { IFS= read -r -N4 v; printf '[%s]:%s\n' "$v" "${#v}"; cat; }"#], 0, "[abcd]:4\n\0");
    w.check(&["-c", r#"printf 'a\nb\n' >one; printf 'a\nb\n' >two; grep -h -A1 a one two; grep -vc '' one; echo "rc=$?""#], 0, "a\nb\n--\na\nb\nrc=1\n");
    w.check(&["-c", r#"printf 'a\nb\0x\0' | sed -z -e 's/^a.b$/ok/' -e 's/^x$/last/'"#], 0, "ok\0last\0");
    w.check(&["-c", r#"printf 'a::b::::c::' | awk 'BEGIN{RS=":+"} {printf "[%s]<%s>\n",$0,RT}'"#], 0, "[a]<::>\n[b]<::::>\n[c]<::>\n");
    w.check(&["-c", r#"printf '%s\n' 1 +2 3 | sort -n"#], 0, "+2\n1\n3\n");
    w.check(&["-c", r#"printf 'abcdefghij\n' | cut -b 7-9,2-4,3-6 --output-delimiter=:"#], 0, "bcdef:ghi\n");
    w.check(&["-c", r#"printf a >a; printf ab >b; cmp -s a b; echo "$?"; cmp -n1 a b; echo "$?"; cmp -s a missing; echo "$?""#], 0, "1\n0\n2\n");
    w.check(&["-c", r#"printf 'YQ' | base64 -d >dec 2>/dev/null; echo "$?:$(cat dec)"; printf 'YQ?=' | base64 -d >dec 2>/dev/null; echo "$?:$(cat dec)"; printf 'YQ==\r\n' | base64 -d >dec 2>/dev/null; echo "$?:$(cat dec)""#], 0, "1:a\n1:a\n1:a\n");
}

#[test]
fn perf_fastpath_correctness_regressions() {
    let w = Work::new();
    // Value::Int & compiled arithmetic for-loops, including @A, declare -p, negative numbers
    w.check(&["-c", r#"s=0; for ((i=1; i<=100; i++)); do ((s+=i)); done; echo "$s:${#s}:${s@A}""#], 0, "5050:4:s='5050'\n");
    w.check(&["-c", r#"x=-42; y=$((x * 2)); printf '%s|%s\n' "$y" "${y@A}""#], 0, "-84|y='-84'\n");

    // sort | head fusion: normal, reverse, unique, numeric, multi-file, missing file PIPESTATUS, -z
    w.check(&["-c", r#"printf '%s\n' d b a c b | sort | head -n 3"#], 0, "a\nb\nb\n");
    w.check(&["-c", r#"printf '%s\n' d b a c b | sort -r | head -n 3"#], 0, "d\nc\nb\n");
    w.check(&["-c", r#"printf '%s\n' d b a c b | sort -u | head -n 3"#], 0, "a\nb\nc\n");
    w.check(&["-c", r#"printf 'd\nb\n' >s1; printf 'c\na' >s2; sort s1 s2 | head -n 3; sort -r s1 s2 | head -n 2"#], 0, "a\nb\nc\nd\nc\n");
    w.check(&["-c", r#"sort nonexistent_sort_file 2>/dev/null | head -n 5; echo "$?:${PIPESTATUS[*]}""#], 0, "0:2 0\n");
    w.check(&["-c", r#"printf 'b\0a\0c\0' >sz; sort -z sz | head -n 1 | wc -c"#], 0, "6\n");

    // cat | grep fusion: literal, regex, -n, missing file, directory, CRLF
    w.check(&["-c", r#"printf 'alpha\r\nERR_999\r\nomega\n' >cg; cat cg | grep -c ERR_999; cat cg | grep -n ERR_999; cat cg | grep -E -c 'ERR_[0-9]+'"#], 0, "1\n2:ERR_999\r\n1\n");
    w.check(&["-c", r#"cat missing_cg 2>/dev/null | grep -c x; echo "$?:${PIPESTATUS[*]}""#], 0, "0\n1:1 1\n");

    // grep -rn parallel multi-file (>= 20 files) deterministic ordering, line numbers, -c, -l
    let gdir = w.0.join("gtree");
    fs::create_dir_all(&gdir).unwrap();
    for i in 0..20 {
        let body = if i % 5 == 0 {
            format!("l1\nNEEDLE_{i:02}\nl3\nNEEDLE_end\n")
        } else {
            format!("plain_{i:02}\nanother\n")
        };
        fs::write(gdir.join(format!("f{i:02}.txt")), body).unwrap();
    }
    w.check(
        &["-c", "grep -rn 'NEEDLE' gtree"],
        0,
        "gtree/f00.txt:2:NEEDLE_00\ngtree/f00.txt:4:NEEDLE_end\ngtree/f05.txt:2:NEEDLE_05\ngtree/f05.txt:4:NEEDLE_end\ngtree/f10.txt:2:NEEDLE_10\ngtree/f10.txt:4:NEEDLE_end\ngtree/f15.txt:2:NEEDLE_15\ngtree/f15.txt:4:NEEDLE_end\n",
    );
    w.check(&["-c", "grep -rl 'NEEDLE' gtree"], 0, "gtree/f00.txt\ngtree/f05.txt\ngtree/f10.txt\ngtree/f15.txt\n");

    // Chunk-boundary (>256 KiB) tests for grep whole-buffer carry & sed literal global fast path
    let mut big = vec![b'a'; 262_140];
    big.extend_from_slice(b"FOOBAR\nline2 FOOBAR\n");
    big.extend_from_slice(&vec![b'b'; 262_140]);
    big.extend_from_slice(b"FOOBAR"); // no trailing newline
    fs::write(w.0.join("bigchunk.txt"), &big).unwrap();
    w.check(&["-c", "grep -c FOOBAR bigchunk.txt; grep -E -c 'FOO[A-Z]+' bigchunk.txt"], 0, "3\n3\n");
    w.check(&["-c", "sed 's/FOOBAR/XY/g' bigchunk.txt | grep -c XY; sed 's/FOOBAR/XY/g' bigchunk.txt | wc -c"], 0, "3\n524294\n");

    // sed -s and -i range reset (reset_cmds without Cmd::clone)
    w.check(&["-c", r#"printf 'a\nb\nc\n' >si1; printf 'x\nb\ny\n' >si2; sed -s '0,/b/d' si1 si2"#], 0, "c\ny\n");
    w.check(&["-c", r#"sed -i '0,/b/d' si1 si2; cat si1 si2"#], 0, "c\ny\n");

    // base64 streaming encode (-w 76, -w 0, -w 4, -w 5, empty, 57B, 58B, >200 KiB round-trip)
    w.check(&["-c", r#"printf '' | base64 | wc -c; printf 'abcdef' | base64 -w 4; printf 'abcdef' | base64 -w 5; printf 'abcdef' | base64 -w 0; echo"#], 0, "0\nYWJj\nZGVm\nYWJjZ\nGVm\nYWJjZGVm\n");
    fs::write(w.0.join("b64in.bin"), (0..200_000u32).map(|i| (i & 0xff) as u8).collect::<Vec<u8>>()).unwrap();
    w.check(&["-c", "base64 b64in.bin | base64 -d | cmp -s - b64in.bin; echo $?"], 0, "0\n");
    // Large wrapped streams: aligned small wraps and partial final lines across chunks.
    w.check(&["-c", "base64 -w 16 b64in.bin | base64 -d | cmp -s - b64in.bin; echo $?"], 0, "0\n");
    w.check(&["-c", "base64 -w 4 b64in.bin | base64 -d | cmp -s - b64in.bin; echo $?"], 0, "0\n");
    // Exact AVX2/scalar block-boundary coverage: every byte value 0..=255.
    fs::write(w.0.join("b64all.bin"), (0u8..=255).collect::<Vec<u8>>()).unwrap();
    w.check(
        &["-c", "base64 -w0 b64all.bin"],
        0,
        "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8gISIjJCUmJygpKissLS4vMDEyMzQ1Njc4OTo7PD0+P0BBQkNERUZHSElKS0xNTk9QUVJTVFVWV1hZWltcXV5fYGFiY2RlZmdoaWprbG1ub3BxcnN0dXZ3eHl6e3x9fn+AgYKDhIWGh4iJiouMjY6PkJGSk5SVlpeYmZqbnJ2en6ChoqOkpaanqKmqq6ytrq+wsbKztLW2t7i5uru8vb6/wMHCw8TFxsfIycrLzM3Oz9DR0tPU1dbX2Nna29zd3t/g4eLj5OXm5+jp6uvs7e7v8PHy8/T19vf4+fr7/P3+/w==",
    );
    w.check(
        &["-c", "base64 b64all.bin"],
        0,
        "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8gISIjJCUmJygpKissLS4vMDEyMzQ1Njc4\nOTo7PD0+P0BBQkNERUZHSElKS0xNTk9QUVJTVFVWV1hZWltcXV5fYGFiY2RlZmdoaWprbG1ub3Bx\ncnN0dXZ3eHl6e3x9fn+AgYKDhIWGh4iJiouMjY6PkJGSk5SVlpeYmZqbnJ2en6ChoqOkpaanqKmq\nq6ytrq+wsbKztLW2t7i5uru8vb6/wMHCw8TFxsfIycrLzM3Oz9DR0tPU1dbX2Nna29zd3t/g4eLj\n5OXm5+jp6uvs7e7v8PHy8/T19vf4+fr7/P3+/w==\n",
    );
    w.check(&["-c", "base64 -w0 b64all.bin | base64 -d | cmp -s - b64all.bin; echo $?"], 0, "0\n");

    // awk fast single-byte RS / field_slice_fast / RT change / sub default $0
    w.check(&["-c", r#"printf 'a 10 2\nb 20 3\nc 30 4' | awk '{s+=$2; c+=$3; r=RT} END{printf "%d:%d:<%s>\n", s, c, r}'"#], 0, "60:9:<>\n");
    w.check(&["-c", r#"printf 'x,15,y\nz,25,w\n' | awk -F, '{s+=$2; sub(/x/,"X"); print $0} END{print s}'"#], 0, "X,15,y\nz,25,w\n40\n");

    // wc -c regular file O(1) stat vs pipe vs /dev/null
    w.check(&["-c", r#"printf 'hello\nworld\n' >wcf; wc -c wcf; cat wcf | wc -c; wc -c /dev/null; wc -l wcf"#], 0, "12 wcf\n12\n0 /dev/null\n2 wcf\n");
}

#[test]
fn deep_v105_compat_regressions() {
    let w = Work::new();

    // 1. Read-write offset coherency across writes on same, duped, dynamic, and subshell fds
    w.check(
        &["-c", r#"printf ab >data; exec 3<>data; read -r -N1 -u3 x; printf Z >&3; if read -r -N1 -u3 y; then printf '%s' "$y" >&3; fi; exec 3>&-"#],
        0,
        "",
    );
    assert_eq!(fs::read(w.0.join("data")).unwrap(), b"aZ");
    w.check(
        &["-c", r#"printf abcdef >data2; exec 3<>data2 4<&3; read -r -N2 -u3 x; printf Z >&4; read -r -N2 -u3 y; echo "$x:$y"; exec 3>&- 4>&-"#],
        0,
        "ab:de\n",
    );

    // 2. read on closed FD preserves variable/array and emits diagnostic
    let out = w.check(
        &["-c", r#"exec 3<&-; x=keep; read -r -u3 x; echo "$?:$x"; a=(old); read -r -u3 -a a; echo "$?:${#a[@]}:${a[*]}"; y=keep; read -r y <&-; echo "$?:$y""#],
        0,
        "1:keep\n1:1:old\n1:keep\n",
    );
    assert!(!out.stderr.is_empty());

    // 3. Dynamic FD dup single-evaluation, non-exec persistence, varredir_close, readonly target order
    w.check(
        &["-c", r#"exec 3>left 4>right; i=3; exec {w}>&$((i++)); printf data >&"$w"; exec {w}>&- 3>&- 4>&-; echo "$i:$(cat left):$(cat right)""#],
        0,
        "4:data:\n",
    );
    w.check(
        &["-c", r#": {w}>out; printf kept >&"$w"; echo "$?:$(cat out)"; exec {w}>&-"#],
        0,
        "0:kept\n",
    );
    w.check(
        &["-c", r#"shopt -s varredir_close; : {x}>one; printf a >&"$x" 2>/dev/null; r1=$?; shopt -u varredir_close; : {y}>two; printf b >&"$y"; r2=$?; exec {y}>&-; echo "$r1:$r2:$(cat one):$(cat two)""#],
        0,
        "1:0::b\n",
    );
    let out = w.check(
        &["-c", r#"readonly rw=old; : {rw}>$(printf x >>cnt; echo ro2); echo "$?:$rw:$(cat cnt):$(cat ro2)""#],
        0,
        "1:old:x:\n",
    );
    assert!(!out.stderr.is_empty());

    // 4. DEBUG / RETURN / ERR traps, set -T (functrace), $BASH_COMMAND, (false)|cat BASH_SUBSHELL
    w.check(
        &["-c", r#"trap 'printf "<%s>\n" "$BASH_COMMAND"' DEBUG; echo hi; false || :; trap - DEBUG"#],
        0,
        "<echo hi>\nhi\n<false>\n<:>\n<trap - DEBUG>\n",
    );
    w.check(
        &["-c", r#"f(){ :; :; }; n=0; trap '((++n))' DEBUG; f; trap - DEBUG; echo "noT=$n"; set -T; n=0; trap '((++n))' DEBUG; f; trap - DEBUG; echo "T=$n""#],
        0,
        "noT=2\nT=5\n",
    );
    w.check(
        &["-c", r#"set -T; trap 'echo debug:$BASH_SUBSHELL' DEBUG; (:); x=$(echo val); trap - DEBUG; printf '[%s]\n' "$x""#],
        0,
        "debug:1\ndebug:0\ndebug:0\n[debug:1\nval]\n",
    );
    w.check(
        &["-c", r#"f(){ trap 'echo inner' DEBUG; :; }; trap 'echo outer' DEBUG; f; :; trap - DEBUG"#],
        0,
        "outer\ninner\ninner\ninner\n",
    );
    w.check(
        &["-c", r#"trap 'echo ret' RETURN; f(){ echo body; return 4; }; f; echo "$?"; g(){ local v=in; trap 'echo "g:$v"' RETURN; return 3; }; v=out; g; echo "$?:$v"; h(){ :; }; h"#],
        0,
        "body\n4\ng:in\n3:out\n",
    );
    w.check(
        &["-c", r#"printf '%s\n' 'echo src' 'return 6' >lib; trap 'echo ret' RETURN; source ./lib; echo "rc=$?""#],
        0,
        "src\nret\nrc=6\n",
    );
    w.check(
        &["-c", r#"set -Eo pipefail; trap 'echo "err:$BASH_SUBSHELL:$?:${PIPESTATUS[*]}"' ERR; (false) | cat; echo "rc=$?""#],
        0,
        "err:1:1:1\nerr:0:1:1 0\nrc=1\n",
    );

    // 5. Arithmetic assignment RHS-before-LHS order & nameref subscript side effects
    w.check(
        &["-c", r#"a=(2 3 4); i=0; echo "$((a[i++] = a[i++])):$i:${a[*]}"; i=0; a=(1 2 3); b=(4 5 6); ((a[i++] = b[i++] = i++)); echo "$i:${a[*]}:${b[*]}""#],
        0,
        "2:2:2 2 4\n3:1 2 0:4 0 6\n",
    );
    w.check(
        &["-c", r#"a=(10 20 30); i=0; declare -n r='a[i++]'; echo "$((r++)):$i:${a[*]}"; i=0; a=(10 20 30); ((r+=2)); echo "$?:$i:${a[*]}""#],
        0,
        "10:2:10 11 30\n0:2:10 12 30\n",
    );

    // 6. @A, @K, @P, nameref @A, nocasematch replacement, and diff -wB/-bB
    w.check(
        &["-c", r#"a=([2]='two words' [5]=''); printf '<%s>\n' "${a[@]@A}" "${a[*]@A}"; declare -A m=(['a b']='one two'); printf '<%s>\n' "${m[@]@K}" "${m[@]@A}"; v='L\nR:\101'; printf '<%s>\n' "${v@P}"; x='hi there'; declare -n nr=x; printf '<%s>\n' "${nr@A}""#],
        0,
        "<declare>\n<-a>\n<a=([2]=\"two words\" [5]=\"\")>\n<declare -a a=([2]=\"two words\" [5]=\"\")>\n<\"a b\" \"one two\" >\n<declare>\n<-A>\n<m=([\"a b\"]=\"one two\" )>\n<L\nR:A>\n<x='hi there'>\n",
    );
    w.check(
        &["-c", r#"shopt -s nocasematch; s='Foo foo'; printf '%s\n' "${s/foo/X}" "${s/#foo/Y}" "${s/%FOO/Z}" "${s#f}"; a=('A' 'a' 'Ab'); printf '%s,' "${a[@]//a/x}"; echo"#],
        0,
        "X foo\nY foo\nFoo Z\nFoo foo\nx,x,xb,\n",
    );
    w.check(
        &["-c", r#"printf 'x\ny\n' >da; printf 'x\n   \ny\n' >db; printf 'x\n\t\ny\n' >dc; diff -qwB da db; echo "wB=$?"; diff -qbB da dc; echo "bB=$?"; diff -qB da db >/dev/null; echo "B=$?""#],
        0,
        "wB=0\nbB=0\nB=1\n",
    );
}

#[test]
fn downstream_feedback_regressions() {
    let w = Work::new();

    // 1. Filesystem safety: cp/ln/mv same-file protection, cp -a hardlinks, ln -T, realpath ""
    w.check(
        &["-c", r#"printf 'keep\n' >f; ln f alias; cp f f 2>/dev/null; r1=$?; cp f alias 2>/dev/null; r2=$?; ln -f f f 2>/dev/null; r3=$?; mv f alias 2>/dev/null; r4=$?; ln -T f alias extra 2>/dev/null; r5=$?; realpath '' 2>/dev/null; r6=$?; printf '%s:%s:%s:%s:%s:%s:%s\n' "$r1" "$r2" "$r3" "$r4" "$r5" "$r6" "$(cat f)""#],
        0,
        "1:1:1:1:1:1:keep\n",
    );

    // 2. Shell core, IO, parser, expand, arith, env
    w.check(
        &["-c", r#"printf 'alpha\n' >rin; x=old; read -n -1 x <rin 2>/dev/null; r1=$?; read -N -1 x <rin 2>/dev/null; r2=$?; read -n nope x <rin 2>/dev/null; r3=$?; read y <rin; printf '%s:%s:%s:%s:%s\n' "$r1" "$r2" "$r3" "$x" "$y""#],
        0,
        "1:1:1:old:alpha\n",
    );
    w.check(
        &["-c", r#"exec 3>fl 4>fr; { printf x >&3; } 3>&4-; printf y >&4; echo "after=$?:$(cat fl):$(cat fr)"; exec 3>&- 4>&-"#],
        0,
        "after=0::xy\n",
    );
    w.check(
        &["-c", r#"v=abc; printf '<%s>|' "${v:4:-1}"; printf '<%s>' {Z..a}; echo; [ -e '' ]; echo "e=$?"; s=aaa; printf '%s:' "${s##+(a)}"; shopt -s extglob; printf '%s:%s\n' "${s#+(a)}" "${s##+(a)}""#],
        0,
        "<>|<Z><[><><]><^><_><`><a>\ne=1\naaa:aa:\n",
    );
    w.check(
        &["-c", "cat <<-EOF\n\thello\\\n\tEOF\n\tEOF\n"],
        0,
        "hello\tEOF\n",
    );
    w.check(
        &["-c", r#"set -u; a=([2]=5); echo "$((a[0] + 1))"; declare -A m=([k]=1); (m['']=1) 2>/dev/null; echo "set=$?""#],
        0,
        "1\nset=1\n",
    );
    w.check(
        &["-c", r#"K=inner M=$K env | grep -E '^(K|M)=' | sort | tr '\n' ','; echo; K=p export K; echo "K=$K""#],
        0,
        "K=inner,M=inner,\nK=p\n",
    );
    w.check(&["-u", "-c", r#"echo "$UNSET_VAR""#], 127, "");
    w.check(&["-eu", "-c", r#"echo "$UNSET_VAR""#], 1, "");

    // 3. printf & jq
    w.check(
        &["-c", r#"printf '<%.*s><%#08x><%.0d><%#.0o><%b>\n' -2 abc 15 0 0 '\101\0102'"#],
        0,
        "<abc><0x00000f><><0><AB>\n",
    );
    w.check(
        &["-c", r#"jq -nc '1000000000000000001 == 1000000000000000000, (1e309 * 0), (9223372036854775807 % 2), (null | has("a")), ([1,2,3] | (.[-1], .[2]) |= empty), ([{key:"k",Value:7}] | from_entries)'"#],
        0,
        "false\nnull\n0\nfalse\n[1,2]\n{\"k\":7}\n",
    );
    w.check(
        &["-c", r#"printf '1\n' >jok; jq -c . jmissing jok 2>/dev/null; echo "rc=$?""#],
        0,
        "1\nrc=2\n",
    );

    // 4. Text tools, sed, awk, date
    w.check(
        &["-c", r#"printf 'ab\n' | tr -d a b 2>/dev/null; echo "tr=$?"; printf '中\n' | wc -m -L | tr -s ' '; printf 'ab' | od -j 3 2>/dev/null; echo "od=$?"; printf 'abx' >c1; printf 'aby' >c2; cmp -i 2 c1 c2 >/dev/null; echo "cmp=$?""#],
        0,
        "tr=1\n 2 2\nod=1\ncmp=1\n",
    );
    w.check(
        &["-c", r#"printf 'b\na\n' >cm1; printf 'a\nb\n' >cm2; comm cm1 cm2 >/dev/null 2>&1; echo "comm=$?""#],
        0,
        "comm=1\n",
    );
    w.check(
        &["-c", r#"printf a | sed G | wc -c; printf 'a\nb\n' | sed -nz 'p;D' | wc -c; printf 'é中 a\n' | sed -E 's/[[:alpha:]]/X/g'; printf 'a\nb\000' | sed -nz l | tr '\0' '!'"#],
        0,
        "3\n4\nXX X\na\\nb$!",
    );
    w.check(
        &["-c", r#"printf 'ab\n' | awk '{match($0,/(a)(b)/,m); printf "%s:%s:%s\n",m[2],m[2,"start"],m[2,"length"]}'; printf 'a::b\n' | awk '{n=split($0,a,":",sep); printf "%d:%s:%s\n",n,a[3],sep[1]}'; printf 'a::b\n' | awk 'BEGIN{FPAT="[[:alpha:]]+"}{print NF,$1,$2}'; printf 'abc\n' | awk 'BEGIN{FIELDWIDTHS="1 2"}{print NF,$1,$2}'"#],
        0,
        "b:2:1\n3:b::\n2 a b\n2 a bc\n",
    );
    w.check(
        &["-c", r#"TZ=UTC date -d '@-0.1' '+%s %N'; TZ=America/New_York date -d '2024-03-10 02:30:00' 2>/dev/null; echo "gap=$?"; TZ=America/New_York date -d '2024-03-09 12:00:00 24 hours' '+%F %T %z'; TZ=UTC date -d '2021-01-01' '+%G-%g-%V'; TZ=UTC date -d '2018-12-31' '+%U'; TZ=UTC date -d '2019-01-01' '+%W'; TZ=UTC date -d '@0.123456789' '+%3N %0e %c'; TZ=UTC date --rfc-3339=seconds -d '@0'"#],
        0,
        "-1 900000000\ngap=1\n2024-03-10 13:00:00 -0400\n2020-20-53\n52\n00\n123 01 Thu Jan  1 00:00:00 1970\n1970-01-01 00:00:00+00:00\n",
    );
}

#[test]
fn downstream_a1cdea4_regressions() {
    let w = Work::new();

    // 1. head/tail: exact pipe -c read, saturated oversized counts, obsolete count flags
    w.check(
        &["-c", r#"printf 'abcdef' | { head -c 2; cat; }; echo; printf 'abc\n' | head -q -c 1 - -; echo; printf '1\n2\n3\n' | head -n 18446744073709551616 | wc -l; printf '1\n2\n3\n' | tail -n 18446744073709551616 | wc -l; printf 'a\nb\nc\n' >ht; head -2q ht ht | tr '\n' ','; echo; printf 'abc' | head -2c; echo"#],
        0,
        "abcdef\nab\n3\n3\na,b,a,b,\nab\n",
    );

    // 2. cat / tac / fold: cross-file state & CRLF ^M$, tac overlapping & NUL sep, fold -b & control width
    w.check(
        &["-c", r#"printf 'a' >c1; printf 'b\n\n\n' >c2; printf '\nc\r' >c3; printf '\nd\re\n' >c4; cat -nsE c1 c2 c3 c4"#],
        0,
        "     1\tab$\n     2\t$\n     3\tc^M$\n     4\td\re$\n",
    );
    w.check(
        &["-c", r#"printf 'a***b' | tac -s '**'; echo; printf 'xababay' | tac -s aba; echo; printf 'a\0b\0' | tac -s '' | od -An -tx1 | tr -s ' '; tac -s 2>/dev/null; echo "rc=$?""#],
        0,
        "ba***\nyxababa\n 62 00 61 00\nrc=1\n",
    );
    w.check(
        &["-c", r#"printf 'a\rb\n' | fold -b -w 2 | od -An -tx1 | tr -s ' '; printf '\007\010\t' | fold -w 1 | od -An -tx1 | tr -s ' '"#],
        0,
        " 61 0d 0a 62 0a\n 07 08 0a 09\n",
    );

    // 3. uniq: flag combos (-du/-Du/-cD), --all-repeated/--group, UTF-8 -w/-s, -z -f, strict args
    w.check(
        &["-c", r#"printf 'a\na\na\nb\n' | uniq -du | wc -c; printf 'a\na\na\nb\n' | uniq -Du | tr '\n' ','; echo; printf 'a\n' | uniq -cD 2>/dev/null; echo "cD=$?"; printf 'a\na\nb\nb\n' | uniq --all-repeated=separate | tr '\n' '|'; echo; printf 'a\na\nb\n' | uniq --group=both | tr '\n' '|'; echo"#],
        0,
        "0\na,a,\ncD=1\na|a||b|b|\n|a|a||b||\n",
    );
    w.check(
        &["-c", r#"printf 'éx\nèx\n' | uniq -w 1 | wc -l; printf 'éx\nèx\n' | LC_ALL=C uniq -w 1 | wc -l; printf 'éx\nèx\n' | uniq -s 1 | wc -l; printf 'éx\nèx\n' | LC_ALL=C uniq -s 1 | wc -l; printf 'a\nx\0b\nx\0' | uniq -z -f 1 | tr '\0' '|'; echo; printf 'x 1\ny 1\n' | uniq --skip-fields=1 | wc -l; uniq a b c 2>/dev/null; echo "extra=$?""#],
        0,
        "2\n1\n1\n2\na\nx|\n1\nextra=1\n",
    );

    // 4. paste: escapes (\r\b\f\v), trailing backslash error, missing -d arg, -s missing file continuation
    w.check(
        &["-c", r#"printf 'a\n' >p1; printf 'b\n' >p2; paste -d '\r\b\f\v' p1 p2 p1 p2 p1 | od -An -tx1 | tr -s ' '; paste -d '\' p1 2>/dev/null; echo "bs=$?"; paste -d 2>/dev/null; echo "noarg=$?"; paste -s missing_paste_file p1 2>/dev/null; echo "s=$?""#],
        0,
        " 61 0d 62 08 61 0c 62 0b 61 0a\nbs=1\nnoarg=1\na\ns=1\n",
    );

    // 5. nl: logical page sections, -p, -h/-f/-d/-l, strict option validation
    w.check(
        &["-c", r#"printf '\\:\\:\\:\nhdr\n\\:\\:\nb1\n\n\nb2\n\\:\nft\n\\:\\:\nb3\n' | nl -b a -h a -f a -l 2 -s ':' -w 1"#],
        0,
        "\n1:hdr\n\n1:b1\n  \n2:\n3:b2\n\n1:ft\n\n1:b3\n",
    );
    w.check(
        &["-c", r#"printf 'a\n#:#:\nb\n' | nl -p -d '#' -s ':' -w 1; printf 'x\n' | nl -d '' -s ':' -w 1; nl -b bad </dev/null 2>/dev/null; echo "b=$?"; nl -n bad </dev/null 2>/dev/null; echo "n=$?""#],
        0,
        "1:a\n\n2:b\n1:x\nb=1\nn=1\n",
    );

    // 6. sed: 1,$c / $,$c vs /a/,/b/c at EOF, 2-addr q/Q error, q trailing newline, -s boundary, N skipping range
    w.check(
        &["-c", r#"printf 'only\n' | sed '1,$c X'; printf 'only\n' | sed '$,$c X'; printf 'start\nmid\n' | sed '/start/,/end/c X' | wc -c; printf 'a\nb\n' | sed '1,2q' 2>/dev/null; echo "q2=$?"; printf 'a\nb\n' | sed '1,2Q 7' 2>/dev/null; echo "Q2=$?"; printf 'noeol' | sed '1q' | wc -c"#],
        0,
        "X\nX\n0\nq2=1\nQ2=1\n6\n",
    );
    w.check(
        &["-c", r#"printf 'a' >s1; printf 'b' >s2; sed -s '' s1 s2 | od -An -tx1 | tr -s ' '; printf '1\n2\n3\n4\n' | sed -n 'N;1,2p' | tr '\n' ','; echo; printf '1\n2\n3\n4\n' | sed -n '1,2{N;p;}' | tr '\n' ','; echo"#],
        0,
        " 61 0a 62\n1,2,\n1,2,\n",
    );

    // 7. md5sum / sha256sum: --tag roundtrip, comments/blanks with --strict, invalid flag combos
    w.check(
        &["-c", r#"printf 'hi\n' >sm.txt; md5sum --tag sm.txt >sm.tag; printf '\n# comment\n' >>sm.tag; md5sum -c --strict sm.tag; echo "m=$?"; sha256sum --tag sm.txt | sha256sum -c --quiet; echo "s=$?"; md5sum --quiet sm.txt 2>/dev/null; echo "q=$?"; md5sum -c -z sm.tag 2>/dev/null; echo "cz=$?"; printf '# only comment\n' | md5sum -c 2>/dev/null; echo "empty=$?""#],
        0,
        "sm.txt: OK\nm=0\ns=0\nq=1\ncz=1\nempty=1\n",
    );

    // 8. find: signed negative age on future file, strict -size/-type, Emacs -regex + -regextype, LC_ALL=C class, %f trailing slash
    w.check(
        &["-c", r#"mkdir -p ftree; printf 'x' >ftree/a.txt; printf 'x' >ftree/b.txt; printf 'x' >ftree/é.txt; touch -d '2099-01-01 00:00:00 UTC' ftree/future.txt; find ftree/future.txt -mmin -0; find ftree/future.txt -mtime 0 | wc -l; find ftree -size 1Q 2>/dev/null; echo "sz=$?"; find ftree -type fd 2>/dev/null; echo "ty=$?"; find ftree -regex '.*\(a\|b\)\.txt' | sort | tr '\n' ','; echo; LC_ALL=C find ftree -name '[[:alpha:]]*.txt' | sort | tr '\n' ','; echo; find ftree/ -maxdepth 0 -printf '<%f>\n'"#],
        0,
        "ftree/future.txt\n0\nsz=1\nty=1\nftree/a.txt,ftree/b.txt,\nftree/a.txt,ftree/b.txt,ftree/future.txt,\n<ftree/>\n",
    );

    // 9. ls: last sort flag wins (-tS/-St), -v version sort, --group-directories-first with -r, -ul vs -lu, POSIXLY_CORRECT
    w.check(
        &["-c", r#"mkdir -p lsd/sub; printf 'small' >lsd/v1~rc1; printf 'much_bigger_payload' >lsd/v1; touch -d '2020-01-01 00:00:00 UTC' lsd/v1; touch -d '2025-01-01 00:00:00 UTC' lsd/v1~rc1; ls -v lsd | tr '\n' ','; echo; ls -tS lsd/v1 lsd/v1~rc1 | tr '\n' ','; echo; ls -St lsd/v1 lsd/v1~rc1 | tr '\n' ','; echo; ls --group-directories-first -r lsd | tr '\n' ','; echo; ls -ul lsd | awk 'NR>1{print $NF}' | tr '\n' ','; echo; ls -lu lsd | awk 'NR>1{print $NF}' | tr '\n' ','; echo"#],
        0,
        "sub,v1~rc1,v1,\nlsd/v1,lsd/v1~rc1,\nlsd/v1~rc1,lsd/v1,\nsub,v1~rc1,v1,\nsub,v1,v1~rc1,\nsub,v1,v1~rc1,\n",
    );

    // 10. realpath: default AllButLast vs -m/-e/-se, trailing slash on file, --relative-to/--relative-base validation
    w.check(
        &["-c", r#"mkdir -p rpdir; printf 'x' >rpdir/plain; realpath rpdir/new >/dev/null; echo "ok=$?"; realpath rpdir/new/sub 2>/dev/null; echo "miss=$?"; realpath rpdir/plain/ 2>/dev/null; echo "fslash=$?"; realpath -se rpdir/new 2>/dev/null; echo "se=$?"; realpath -s rpdir/new/sub >/dev/null; echo "s=$?"; realpath --relative-to=rpdir/missing/sub rpdir/plain 2>/dev/null; echo "rt=$?"; realpath --relative-to= rpdir/plain 2>/dev/null; echo "rte=$?""#],
        0,
        "ok=0\nmiss=1\nfslash=1\nse=1\ns=0\nrt=1\nrte=1\n",
    );

    #[cfg(unix)]
    {
        // Unix-only verification: filenames with backslash/newline in md5sum, symlinks in ls & realpath
        w.check(
            &["-c", r#"mkdir -p udir/real; ln -s real udir/dlink; ln -s nowhere udir/broken; ls -F udir/dlink; ls -L udir/broken 2>/dev/null; echo "lL=$?"; ls -lL udir 2>/dev/null | grep -c '^l?????????'; realpath udir/broken >/dev/null; echo "rp_dang=$?"; realpath udir/broken/child 2>/dev/null; echo "rp_nest=$?""#],
            0,
            "udir/dlink@\nlL=2\n1\nrp_dang=0\nrp_nest=1\n",
        );
        w.check(
            &["-c", r#"f=$'u\\a\nb'; printf 'data' >"$f"; md5sum "$f" | md5sum -c --quiet; echo "m=$?"; md5sum --tag "$f" | md5sum -c --quiet; echo "t=$?""#],
            0,
            "m=0\nt=0\n",
        );
    }
}

#[test]
fn v106_f938ce1_compat_regressions() {
    let w = Work::new();

    // 7e49830 regression: LC_ALL=C find -regex '.*'
    w.check(
        &["-c", r#"touch f_creg; LC_ALL=C find f_creg -regex '.*'"#],
        0,
        "f_creg\n",
    );

    // FL-01: cd/OLDPWD, pushd/popd/dirs
    w.check(
        &["-c", r#"mkdir -p d1 d2; unset PWD OLDPWD; cd d1; printf "%s|%s\n" "${PWD:+set}" "${OLDPWD+set}"; cd ..; pushd d1 >/dev/null; pushd -n +1; pushd -n missing >/dev/null; printf "n=%s\n" "$(dirs -p | wc -l)""#],
        0,
        "set|\nn=3\n",
    );

    // FL-02/03/04/06: shuf, tr, cut, mktemp
    w.check(
        &["-c", r#"shuf -r -n0 -o empty.shuf; wc -c < empty.shuf; shuf -e a -i 1-2 2>/dev/null; echo "se=$?"; printf 'ab' | tr '[=a=]' X; echo; printf ' 0' | tr '\400' XY; echo; printf 'ab' | tr '[a*]' X 2>/dev/null; echo "tr=$?"; printf 'a\0b\0c\n' | cut -d '' -f2; printf 'a:b:c\n' | cut -d: -f1,3 --output-delimiter='' | od -An -tx1 | tr -s ' '; cut -b1 -f1 </dev/null 2>/dev/null; echo "cut=$?"; mkdir -p mbox; p=$(mktemp -p mbox t.XXXXXX); case "$p" in mbox/t.*) echo "mk=ok";; esac; mktemp a.XXX b.XXX 2>/dev/null; echo "mke=$?""#],
        0,
        "0\nse=1\nXb\nXY\ntr=1\nb\n 61 00 63 0a\ncut=1\nmk=ok\nmke=1\n",
    );

    // FL-07: IFS splitting on unquoted default/alt literals and unquoted $@/$*/arrays
    w.check(
        &["-c", r#"set -f; IFS=,; unset v; set -- ${v:-a,"b,c",d}; printf "d=%s:" "$#"; printf "<%s>" "$@"; echo; set -- ${v:-a\,b,c}; printf "e=%s:" "$#"; printf "<%s>" "$@"; echo; set -- A "" B; set -- $@; printf "at=%s:" "$#"; printf "<%s>" "$@"; echo; set -- A, B; set -- $@; printf "ts=%s:" "$#"; printf "<%s>" "$@"; echo; IFS=" ,"; set -- "" " " ", b"; set -- $@; printf "sp=%s:" "$#"; printf "<%s>" "$@"; echo"#],
        0,
        "d=3:<a><b,c><d>\ne=2:<a,b><c>\nat=3:<A><><B>\nts=3:<A><><B>\nsp=1:<b>\n",
    );

    // FL-08: read trailing non-ws IFS delimiter & escaped -a array
    w.check(
        &["-c", r#"IFS=,; printf 'a,\n' | { read -r a; printf '<%s>\n' "$a"; }; printf 'a,b,\n' | { read -r a b; printf '<%s><%s>\n' "$a" "$b"; }; printf 'a\,b,c\n' | { read -a arr; printf '%s:<%s><%s>\n' "${#arr[@]}" "${arr[0]}" "${arr[1]}"; }"#],
        0,
        "<a>\n<a><b>\n2:<a,b><c>\n",
    );

    // FL-09: parameter @ transforms
    w.check(
        &["-c", r#"unset x; show(){ printf "%s:" "$#"; for a; do printf "<%s>" "$a"; done; echo; }; show "${x@Q}"; show ${x@Q}; x="a b"; show "${x@k}"; show "${x@K}"; declare -a y=([2]=focused); show "${y@A}"; show "${y[2]@k}"; set -- "a b" "" c; show "${@@k}"; LC_ALL=C; z=é; show "${z@U}"; u=$'a\u0085b'; show "${u@Q}""#],
        0,
        "1:<>\n0:\n1:<'a b'>\n1:<'a b'>\n1:<declare -a y>\n1:<'focused'>\n3:<'a b'><''><'c'>\n1:<é>\n1:<$'a\\302\\205b'>\n",
    );

    // FL-10: env & printenv
    w.check(
        &["-c", r#"env -i -- FL_A=demo; env -i0 FL_A=demo | od -An -tx1 | tr -s ' '; env -i -C . 2>/dev/null; echo "c=$?"; env -i FL_A=demo -u FL_A 2>/dev/null; echo "u=$?"; export FL_A=demo; printenv -00 FL_A | wc -c; printenv FL_A -0; echo "pe=$?""#],
        0,
        "FL_A=demo\n 46 4c 5f 41 3d 64 65 6d 6f 00\nc=125\nu=127\n5\ndemo\npe=1\n",
    );

    // FL-11: printf numeric parsing, -0.0, escape warnings, invalid option
    w.check(
        &["-c", r#"printf -- '%u\n' 18446744073709551615; printf -- '%x\n' 0xffffffffffffffff; printf -- '%d\n' -0x8000000000000000; printf -- '%.2f\n' 0x1p2; printf -- '%f\n' -0.0; out=$(printf -- '%d' 0019 2>/dev/null); echo "o=$out:$?"; out=$(printf -- '%.2f' 3.5rest 2>/dev/null); echo "f=$out:$?"; printf -Q hello 2>/dev/null; echo "q=$?""#],
        0,
        "18446744073709551615\nffffffffffffffff\n-9223372036854775808\n4.00\n-0.000000\no=1:1\nf=3.50:1\nq=2\n",
    );

    // FL-12: seq precision, i128, hex float, -f validation, -w
    w.check(
        &["-c", r#"seq 1e-2 1e-2 3e-2 | tr '\n' ','; echo; seq 0 0.1 0.29999999999 | tr '\n' ','; echo; seq 9223372036854775808 9223372036854775809 | tr '\n' ','; echo; seq 9007199254740992.0 1 9007199254740994.0 | wc -l; seq 0x1p-1 0x1p-1 0x1p0 | tr '\n' ','; echo; seq -w 8 3 10; seq -f '%+.1f' 1 1; seq -f '%d' 1 2 2>/dev/null; echo "fd=$?"; seq -w -f '%.1f' 1 2 2>/dev/null; echo "wf=$?""#],
        0,
        "0.01,0.02,0.03,\n0.0,0.1,0.2,\n9223372036854775808,9223372036854775809,\n3\n0.5,1,\n08\n+1.0\nfd=1\nwf=1\n",
    );

    // FL-13: expr BigInt, short-circuit, 00/-00, BRE longest/backref, C/UTF-8 locale
    w.check(
        &["-c", r#"expr -- 9223372036854775807 + 1; expr -- 4294967296 '*' 4294967296; expr -- 1 '|' 1 / 0; expr -- 0 '&' 1 / 0; echo "and=$?"; expr -- 00 >/dev/null; echo "z00=$?"; expr -- aaa : 'a\|aaa'; expr -- abab : '\(ab\)\1'; LC_ALL=C expr -- length 'é中'; LC_ALL=C.UTF-8 expr -- 'é' : '[[:alpha:]]'; expr -- +7 + 0 2>/dev/null; echo "p7=$?""#],
        0,
        "9223372036854775808\n18446744073709551616\n1\n0\nand=1\nz00=1\n3\nab\n5\n1\np7=2\n",
    );

    // FL-14 & FL-15: wc Unicode/NUL/--total/--files0-from & basename/dirname
    w.check(
        &["-c", r#"printf 'a\u2003b\n' | LC_ALL=C.UTF-8 wc -w; printf '\0\n' | wc -w; printf 'a\n' >w1; printf 'b\nc\n' >w2; wc -l --total=only w1 w2; printf 'w1\0w2\0' | wc -c --files0-from=- | tr '\n' '|'; echo; basename -zs.txt a.txt | tr '\0' '\n'; basename dir/a -s; basename a b c 2>/dev/null; echo "be=$?"; dirname -zz a/b c/d | tr '\0' ','; echo; POSIXLY_CORRECT=1 dirname a/b -z | tr '\n' ','; echo"#],
        0,
        "2\n1\n3\n2 w1|4 w2|6 total|\na\na\nbe=1\na,c,\na,.,\n",
    );

    // Prior f938ce1 groups: POSIX special builtins, umask/ulimit, diff/cmp, mkdir/rmdir, touch, du, base64, comm, od
    w.check(
        &["-c", r#"set -o posix; v=old; v=new :; echo "c=$v"; v=old; v=new export pinned=1; echo "e=$v/$pinned"; ( . ./no_such_file_xyz 2>/dev/null; echo bad ); echo "dot=$?""#],
        0,
        "c=new\ne=new/1\ndot=1\n",
    );
    w.check(
        &["-c", r#"umask 022; umask u=rwx,g=rx,o=; umask; ulimit -z 2>/dev/null; echo "ul=$?""#],
        0,
        "0027\nul=2\n",
    );
    w.check(
        &["-c", r#"printf '\351\n' >dL; printf '\350\n' >dR; diff -q dL dR >/dev/null; echo "dq=$?"; printf 'x\0\n' >nL; printf 'x' >nR; diff -aq nL nR >/dev/null; echo "daq=$?"; mkdir -p cD cE; cmp -s cD cE 2>/dev/null; echo "cd=$?"; printf abc | cmp - -; echo "css=$?"; mkdir --mode=bad bdir 2>/dev/null; echo "mk=$?"; mkdir -p r1/r2 && rmdir -pv r1/r2; printf 'AB==YQ==' | base64 -d 2>/dev/null | wc -c; printf 'a\nc\n' >cmL; printf 'b\nc\n' >cmR; comm --output-delimiter '|' cmL cmR | tr '\n' ','; echo; printf abcd | od -An -j0x2 -tx1 | tr -s ' '; mkdir -p duD; du -as duD 2>/dev/null; echo "du=$?""#],
        0,
        "dq=1\ndaq=1\ncd=2\ncss=0\nmk=1\nrmdir: removing directory, 'r1/r2'\nrmdir: removing directory, 'r1'\n1\na,|b,||c,\n 63 64\ndu=1\n",
    );
}

#[test]
fn v107_6234198_audit_regressions() {
    let w = Work::new();

    // F01: tee --output-error=exit / exit-nopipe / warn / warn-nopipe
    w.check(
        &["-c", r#"mkdir -p tdir; printf seed >tout; printf new | tee --output-error=exit tdir tout >/dev/null 2>/dev/null; echo "e=$?:$(cat tout)"; printf seed >tout; printf new | tee --output-error=exit-nopipe tdir tout >/dev/null 2>/dev/null; echo "en=$?:$(cat tout)"; printf seed >tout; printf new | tee --output-error=warn tdir tout >/dev/null 2>/dev/null; echo "w=$?:$(cat tout)"; printf seed >tout; printf new | tee --output-error=warn-nopipe tdir tout >/dev/null 2>/dev/null; echo "wn=$?:$(cat tout)""#],
        0,
        "e=1:seed\nen=1:seed\nw=1:new\nwn=1:new\n",
    );

    // F02: cmp overflow skips, lowercase k/kB suffixes, reject c/w/b, leading space, +0/-0, hex/octal
    w.check(
        &["-c", r#"printf x >cL; printf y >cR; cmp cL cR 18446744073709551615 18446744073709551615 2>/dev/null; echo "ov1=$?"; cmp cL cR 9223372036854775808 9223372036854775808 2>/dev/null; echo "ov2=$?"; cmp -i 9223372036854775808 cL cR 2>/dev/null; echo "ov3=$?"; printf abc >cA; printf xbc >cB; cmp -i ' +1' cA cB; echo "sp=$?"; cmp -i -0 cA cA; echo "z=$?"; cmp -n 1k cA cA; echo "k=$?"; cmp -n 1kB cA cA; echo "kb=$?"; cmp -n 1b cA cA 2>/dev/null; echo "b=$?""#],
        0,
        "ov1=2\nov2=2\nov3=2\nsp=0\nz=0\nk=0\nkb=0\nb=2\n",
    );

    // F03: base64 --wrap / -w with leading +, whitespace, -0
    w.check(
        &["-c", r#"printf abcde | base64 --wrap=+4 | tr '\n' '|'; echo; printf abcde | base64 -w +004 | tr '\n' '|'; echo; printf a | base64 -w ' 4' | tr '\n' '|'; echo; printf a | base64 -w -0; echo; printf a | base64 -w +0; echo"#],
        0,
        "YWJj|ZGU=|\nYWJj|ZGU=|\nYQ==|\nYQ==\nYQ==\n",
    );

    // POSIX redirection brace expansion
    w.check(
        &["-c", r#"printf keep >'{x,y}'; set -o posix; v="a b"; printf NEW > "$v"; printf NEW > $v; printf NEW > {x,y} 2>/dev/null; echo "r=$?:$(cat '{x,y}')"; printf NEW >> {x,y} 2>/dev/null; echo "a=$?"; printf NEW >| {x,y} 2>/dev/null; echo "c=$?""#],
        0,
        "r=1:keep\na=1\nc=1\n",
    );

    // unset clustered options, -nv/-vn, -v -f conflict, unknown opt, scalar subscripts
    w.check(
        &["-c", r#"x=old; declare -n ref=x; unset -nv ref; echo "nv=$?:${x-u}:${ref-u}"; declare -n ref=x; unset -vn ref; echo "vn=$?:${x-u}:${ref-u}"; x=sc; unset -nv x; echo "nvsc=$?:$x"; f() { :; }; unset -vf f 2>/dev/null; echo "vf=$?"; unset -z x 2>/dev/null; echo "z=$?:$x"; unset 'x[2]' 2>/dev/null; echo "s2=$?:$x"; unset 'x[-1]' 2>/dev/null; echo "sm1=$?:$x"; unset 'x[@]' 2>/dev/null; echo "sat=$?:$x"; unset 'x[0]'; echo "s0=$?:${x-u}"; readonly rx=1; unset -n rx 2>/dev/null; echo "ro=$?:$rx""#],
        0,
        "nv=0:old:u\nvn=0:old:u\nnvsc=0:sc\nvf=1\nz=2:sc\ns2=1:sc\nsm1=1:sc\nsat=1:sc\ns0=0:u\nro=1:1\n",
    );

    // mv -t/-T conflict, --update=none-fail vs -n/-f/-i, --backup, -S, --strip-trailing-slashes
    w.check(
        &["-c", r#"mkdir -p mtd; printf SRC >ms; printf DST >md; mv -t mtd -T ms 2>/dev/null; echo "c1=$?"; mv --update=none-fail -f ms md 2>/dev/null; echo "nf=$?:$(cat md)"; mv --update=none-fail -n ms md 2>/dev/null; echo "nn=$?:$(cat md)"; mv -S .bak -b ms md; echo "bk=$?:$(cat md):$(cat md.bak)"; printf A >m1; ln m1 m2; mv -n m1 m2 2>/dev/null; echo "hl=$?""#],
        0,
        "c1=1\nnf=1:DST\nnn=0:DST\nbk=0:SRC:DST\nhl=0\n",
    );

    // test / [ / [[ -ef hardlinks and empty path for -ef/-nt/-ot
    w.check(
        &["-c", r#"printf hi >tf1; ln tf1 tf2; test tf1 -ef tf2; echo "hl=$?"; [[ tf1 -ef tf2 ]]; echo "hl2=$?"; test '' -ef .; echo "e1=$?"; [[ '' -ef . ]]; echo "e2=$?"; test '' -nt tf1; echo "nt=$?"; test '' -ot tf1; echo "ot=$?""#],
        0,
        "hl=0\nhl2=0\ne1=1\ne2=1\nnt=1\not=0\n",
    );

    // paste parallel mode: missing file does not consume stdin
    w.check(
        &["-c", r#"printf 'one\ntwo\n' | { paste - no_such_paste_file 2>/dev/null; echo "rc=$?"; cat; }"#],
        0,
        "rc=1\none\ntwo\n",
    );

    // EXIT trap self-replacement & POSIX top-level invalid return
    w.check(
        &["-c", r#"(trap 'echo first; trap "echo second" EXIT' EXIT; exit 7); echo "sub=$?"; v=$(trap 'echo c1; trap "echo c2" EXIT' EXIT; exit 5); echo "cs=$?:$v""#],
        0,
        "first\nsub=7\ncs=5:c1\n",
    );
    w.check(&["-c", r#"set -o posix; trap 'return 9' EXIT; true"#], 2, "");

    // touch -r + -d combined relative base (including across DST) & leading UTC timezone
    w.check(
        &["-c", r#"touch -d '@1200000000' tref; touch -r tref -d '2 seconds' tout; date -u -r tout +%s; TZ=America/New_York touch -d 'UTC 2024-01-01' tutc; date -u -r tutc +%s; touch -d '@1300000000' tdst; TZ=America/New_York touch -r tdst -d '-1 day' tdst2; date -u -r tdst2 +%s"#],
        0,
        "1200000002\n1704067200\n1299913600\n",
    );

    // nproc OMP_NUM_THREADS/OMP_THREAD_LIMIT/--, uname --/-p/-i, sleep --/hex/ws
    w.check(
        &["-c", r#"export OMP_NUM_THREADS=' 2,3 '; nproc --; export OMP_THREAD_LIMIT=1; nproc; unset OMP_NUM_THREADS OMP_THREAD_LIMIT; uname -- >/dev/null; echo "u=$?"; uname -p; uname -i; sleep --; echo "s0=$?"; sleep ' 0.001s'; echo "s1=$?"; sleep 0x1p-10s; echo "s2=$?"; sleep -- -0; echo "s3=$?"; sleep 0 -- --help 2>/dev/null; echo "s4=$?""#],
        0,
        "2\n1\nu=0\nunknown\nunknown\ns0=0\ns1=0\ns2=0\ns3=0\ns4=1\n",
    );

    // type clustered flags, -f, -P, --, func body, command -v mixed, hash
    w.check(
        &["-c", r#"type -- read; type -P read 2>/dev/null; echo "pr=$?"; widget() { :; }; type -t -f widget 2>/dev/null; echo "tf=$?"; type widget | head -n 2; command -v read missing_xyz_99; echo "cv=$?"; hash missing_xyz_99 2>/dev/null; echo "hm=$?"; hash -p /bin/demo demo; hash -t demo; hash -d demo; hash -t demo 2>/dev/null; echo "hd=$?""#],
        0,
        "read is a shell builtin\npr=1\ntf=1\nwidget is a function\nwidget () \nread\ncv=0\nhm=1\n/bin/demo\nhd=1\n",
    );

    // wait POSIX re-wait = 127, wait -p array subscript
    w.check(
        &["-c", r#"set -o posix; (exit 7) & pid=$!; wait "$pid"; echo "w1=$?"; wait "$pid" 2>/dev/null; echo "w2=$?"; (exit 3) & pid2=$!; wait -p 'wp[1]' "$pid2"; echo "wp=$?:$([ "${wp[1]}" = "$pid2" ] && echo ok)""#],
        0,
        "w1=7\nw2=127\nwp=3:ok\n",
    );

    // printf -v NUL truncation & %Q
    w.check(
        &["-c", r#"printf -v pv -- 'A\000B'; printf '%s\n' "$pv" | wc -c; printf -v pq -- 'pre:%2.3Q' 'a b'; printf '<%s>\n' "$pq"; declare -i pi=2; printf -v pi -- 'A\000B'; echo "pi=$?:$pi""#],
        0,
        "2\n<pre:a\\ b>\npi=0:0\n",
    );

    // getopts OPTERR=0, loud missing unset OPTARG, readonly, bad-dest advance, OPTIND clamp, ::
    w.check(
        &["-c", r#"OPTERR=0; set -- -z; getopts a o 2>ge; echo "q=$?:$o:$(wc -c < ge | tr -d ' ')"; OPTIND=1; set -- -a val -b; getopts a:b: o; getopts a:b: o 2>/dev/null; echo "lm=$?:$o:${OPTARG-U}"; OPTIND=1; set -- -a -b; getopts ab 'o[1]' 2>/dev/null; r1=$?; getopts ab o; echo "bd=$r1:$?:$o:$OPTIND"; OPTIND=5; set -- -a; getopts a o; echo "cl=$?:$OPTIND"; OPTIND=1; set -- -b; getopts ::b: o; echo "dc=$?:$o:<${OPTARG-U}>""#],
        0,
        "q=0:?:0\nlm=0:?:U\nbd=1:0:b:3\ncl=1:2\ndc=0:::<>\n",
    );
    w.check(
        &["-c", r#"set -- -a; readonly ro_o=held; getopts a ro_o 2>/dev/null; echo "ro=$?:$ro_o:$OPTIND""#],
        0,
        "ro=2:held:2\n",
    );

    // mapfile whitespace numeric args & u32 wrap
    w.check(
        &["-c", r#"printf 'one\ntwo\nthree\n' | { mapfile -t -O 4294967295 a; echo "$?:${a[4294967295]}:${a[0]}:${a[1]}"; }; printf 'x\ny\n' | { mapfile -t -n ' 1 ' b; echo "$?:${#b[@]}:${b[0]}"; }"#],
        0,
        "0:one:two:three\n0:1:x\n",
    );

    // umask 0..0o7777 and umask -S with mode
    w.check(
        &["-c", r#"umask 022; umask 1077; echo "rc=$?"; umask; umask -S 027; umask -Sp 022"#],
        0,
        "rc=0\n0077\nu=rwx,g=rx,o=\nu=rwx,g=rx,o=rx\n",
    );

    // nl overflow + C.UTF-8 -bp^.$ on NUL/0xff, comm equal-only unsorted, cut -c in C locale, od --endian/float/align, tail -2q, tr octal warn
    w.check(
        &["-c", r#"printf 'a\nb\n' | nl -v9223372036854775807 2>/dev/null; echo "nlov=$?"; printf '\0\n\377\na\n' | LC_ALL=C.UTF-8 nl -bp'^.$' | tr '\0\377' 'ZX'; printf 'b\na\n' >cm1; printf 'b\na\n' >cm2; comm cm1 cm2 >/dev/null 2>cme; echo "cm=$?:$(wc -c < cme | tr -d ' ')"; printf '\303\251a\n' | LC_ALL=C cut -c1 | od -An -tx1 | tr -d ' \n'; echo; printf 'AB' | od -An --endian=big -tx2 | tr -d ' \n'; echo; printf 'a' | od -An -tf4 | tr -d ' \n'; echo; printf 'AB' | od -An -tx1 -to2 | tr '\n' '|'; echo; printf 'a\nb\n' | tail -2q 2>/dev/null; echo "t2q=$?"; printf '0' | tr '\400' AB 2>tre; grep -q 'ambiguous octal escape' tre && echo "tr=warn""#],
        0,
        "9223372036854775807\ta\nnlov=1\n       Z\n       X\n     1\ta\ncm=0:0\nc30a\n4142\n1.36e-43\n  41 42| 041101|\nt2q=1\nBtr=warn\n",
    );

    // realpath -s / -L / -se checks
    w.check(
        &["-c", r#"mkdir -p rpbase; printf x >rpplain; realpath -s rpplain/ 2>/dev/null; echo "r1=$?"; realpath -s rpplain/file 2>/dev/null; echo "r2=$?"; realpath -s rpbase/new/../x 2>/dev/null; echo "r3=$?"; realpath -L rpbase/new/../x 2>/dev/null; echo "r4=$?"; realpath -s rpbase/new/file >/dev/null; echo "r5=$?""#],
        0,
        "r1=1\nr2=1\nr3=1\nr4=1\nr5=0\n",
    );

    #[cfg(unix)]
    {
        // Linux-specific: realpath backslash filename, touch -h symlink/dangling, mv -u symlink mtime, uname real nodename
        w.check(
            &["-c", r#"mkdir -p rpx && printf a > 'rpx/x\y' && mkdir -p rpx/x && printf b > rpx/x/y && realpath --relative-to=rpx 'rpx/x\y'"#],
            0,
            "x\\y\n",
        );
        w.check(
            &["-c", r#"ln -s no_such_target dang && touch -h -d '@1234567890' dang && echo ok"#],
            0,
            "ok\n",
        );
        w.check(
            &["-c", r#"printf PAY >pay; printf SRC >msrc; ln -s pay mdst; touch -h -d '@1000000000' mdst; touch -d '@1200000000' msrc; touch -d '@1300000000' pay; mv -u msrc mdst; cat mdst"#],
            0,
            "SRC",
        );
        w.check(
            &["-c", r#"HOSTNAME=fake_host_99 uname -n | grep -vq '^fake_host_99$' && echo ok"#],
            0,
            "ok\n",
        );
    }
}

#[test]
fn perf_streaming_and_linear_diff_regressions() {
    let w = Work::new();

    // 1. diff: -q streaming & ignore flags + linear-space Myers across large & repeated inputs + -U 0
    w.check(
        &[
            "-c",
            r#"
seq 1 3000 > dA
cp dA dB
diff -q dA dB; echo "qeq=$?"
sed '1500s/1500/1500_X/' dA > dC
diff -q dA dC >/dev/null; echo "qne=$?"
printf 'hello  world\n\nfoo\r\n' > diA
printf 'HELLO world\nFOO\n' > diB
diff -q -i -b -B --strip-trailing-cr diA diB; echo "qign=$?"
diff -U 0 dA dC | grep -E '^(@@|-1500|\+1500)'
seq 1 400 | awk '{print "tok_" ($1 % 17)}' > rA
seq 1 400 | awk '{if ($1 % 29 == 0) print "EDIT_" $1; else print "tok_" (($1 + 3) % 17)}' > rB
diff -u rA rB | grep -c '^[-+]' | awk '{print ($1 > 20 ? "rep=ok" : "rep=bad")}'
"#,
        ],
        0,
        "qeq=0\nqne=1\nqign=0\n@@ -1500 +1500 @@\n-1500\n+1500_X\nrep=ok\n",
    );

    // 2. head/tail seekable (>128 KiB) vs pipe parity
    w.check(
        &[
            "-c",
            r#"
seq -w 1 15000 > big15k
cmp <(tail -n 7 big15k) <(cat big15k | tail -n 7); echo "tn=$?"
cmp <(tail -c 99 big15k) <(cat big15k | tail -c 99); echo "tc=$?"
cmp <(tail -n +14995 big15k) <(cat big15k | tail -n +14995); echo "tp=$?"
cmp <(head -n -14995 big15k) <(cat big15k | head -n -14995); echo "hn=$?"
cmp <(head -c -89950 big15k) <(cat big15k | head -c -89950); echo "hc=$?"
tail -n 3 big15k | tr '\n' ','
echo
head -n -14997 big15k | tr '\n' ','
echo
"#,
        ],
        0,
        "tn=0\ntc=0\ntp=0\nhn=0\nhc=0\n14998,14999,15000,\n00001,00002,00003,\n",
    );

    // 3. tac >64 KiB chunk boundary: single-byte and overlapping multi-byte separators (seekable vs pipe parity)
    w.check(
        &[
            "-c",
            r#"
seq -w 1 15000 > tbig
cmp <(tac tbig) <(cat tbig | tac); echo "tac1=$?"
# Build >65536 bytes with overlapping 'aa' straddling 65536 boundary
awk 'BEGIN{for(i=0;i<6553;i++) printf "0123456789"; printf "xaaab_end"}' > tov
cmp <(tac -s aa tov) <(cat tov | tac -s aa); echo "tac_ov=$?"
cmp <(tac -b -s aa tov) <(cat tov | tac -b -s aa); echo "tac_bov=$?"
"#,
        ],
        0,
        "tac1=0\ntac_ov=0\ntac_bov=0\n",
    );

    // 4. uniq, nl, fold streaming over >128 KiB
    w.check(
        &[
            "-c",
            r#"
awk 'BEGIN{for(i=1;i<=10000;i++){printf "k%05d\n", int((i-1)/2)}}' > ubig
uniq -c ubig | wc -l
uniq -d ubig | wc -l
uniq -u ubig | wc -l
uniq --all-repeated=separate ubig | wc -l
nl -ba -w4 -nrz -s: ubig | tail -n 1
awk 'BEGIN{for(i=0;i<2000;i++) print "abcdefghijklmnopqrstuvwxyz 0123456789 ABCDEFGHIJKLMNOPQRSTUVWXYZ"}' > fbig
fold -w 20 fbig | wc -l
fold -sw 20 fbig | head -n 2 | tr '\n' '|'
echo
"#,
        ],
        0,
        "5000\n5000\n0\n14999\n10000:k04999\n8000\nabcdefghijklmnopqrst|uvwxyz 0123456789 |\n",
    );

    // 5. paste, comm, join, split streaming over >64 KiB
    w.check(
        &[
            "-c",
            r#"
seq -w 1 10000 > s1
seq -w 5001 15000 > s2
paste -d: s1 s2 | tail -n 1
printf 'a\nb\nc\n' | paste - - | tr '\n' '|'
echo
comm -12 s1 s2 | wc -l
comm --total s1 s2 | tail -n 1 | tr '\t' ','
awk 'BEGIN{for(i=1;i<=5000;i++) printf "k%05d,A%d\n", i, i}' > j1
awk 'BEGIN{for(i=1;i<=5000;i++) { printf "k%05d,B%d\n", i, i; if (i==2500) printf "k%05d,B2500_dup\n", i }}' > j2
join -t, j1 j2 | wc -l
join -t, -o auto -e NA -a 1 <(printf 'k1,a\nk2,b\n') <(printf 'k1,x,y\n') | tr '\n' '|'
echo
join -t, --header <(printf 'id,v1\nk1,a\n') <(printf 'id,v2\nk1,b\n') | tr '\n' '|'
echo
mkdir -p spdir
split -l 2500 s1 spdir/p_
ls spdir | wc -l
cat spdir/p_* | cmp - s1; echo "spl=$?"
mkdir -p spempty
: > emptyf
split -b 100 emptyf spempty/e_
ls spempty | wc -l
"#,
        ],
        0,
        "10000:15000\na\tb|c\t|\n5000\n5000,5000,5000,total\n5001\nk1,a,x,y|k2,b,NA,NA|\nid,v1,v2|k1,a,b|\n4\nspl=0\n0\n",
    );

    // 6. base64 -d & od streaming over >64 KiB
    w.check(
        &[
            "-c",
            r#"
awk 'BEGIN{for(i=0;i<2000;i++) printf "0123456789abcdef0123456789ABCDEF\n"}' > rawb
base64 rawb > encb
base64 -d encb | cmp - rawb; echo "b64=$?"
printf '@@@@' >> encb
base64 -d encb >/dev/null 2>/dev/null; echo "b64err=$?"
printf 'hello\0world\0ab\0longstring\0' > sbin
od -An -S 4 sbin | tr '\n' ','
echo
od -j 65967 -N 16 -An -tx1 rawb | tr -s ' '
od -j 66000 -An -tx1 rawb; echo "odeof=$?"
printf 'AAAAAAAAAAAAAAAA' > rep16
cat rep16 rep16 rep16 > rep48
od -tx1 rep48 | grep -c '^\*$'
"#,
        ],
        0,
        "b64=0\nb64err=1\nhello,world,longstring,\n 30 31 32 33 34 35 36 37 38 39 61 62 63 64 65 66\nodeof=0\n1\n",
    );

    // 7. sort -n parallel packed sort (>32,768 lines) + edge cases (-0.0, negatives, floats, >15 digits, -u, -s, -r)
    w.check(
        &[
            "-c",
            r#"
awk 'BEGIN{for(i=40000;i>=1;i--) print ((i*7919) % 40000) - 20000}' | sort -n | awk 'NR==1{a=$0} NR==40000{b=$0} {if(NR>1 && $0+0 < p+0) bad=1; p=$0} END{print a, b, bad+0}'
printf -- '-0.0\n0\n-10.5\n-2\n9999999999999999\n9999999999999991\n1.25\n1.2\n' | sort -n | tr '\n' ','
echo
printf '2 b\n2 a\n1 z\n' | sort -ns -k1,1 | tr '\n' '|'
echo
printf '2 b\n2 a\n1 z\n' | sort -nu -k1,1 | tr '\n' '|'
echo
"#,
        ],
        0,
        "-20000 19999 0\n-10.5,-2,-0.0,0,1.2,1.25,9999999999999991,9999999999999999,\n1 z|2 b|2 a|\n1 z|2 b|\n",
    );
}

#[test]
fn v109_audit_regressions() {
    let w = Work::new();

    // 1. P0 & v1.0.9 regressions: uniq in-place, od -j shared stdin / -N 0 / -S conflict, tac >300 KiB + shared stdin
    w.check(
        &[
            "-c",
            r#"
printf 'a\na\nb\nb\n' > uip
uniq uip uip
tr '\n' ',' < uip; echo
printf '0123456789' > odin
{ od -j 20 -An -tx1 2>/dev/null; echo "odrc=$?"; cat; } < odin
od -N 0 no_such_od_file 2>/dev/null; echo "odn0=$?"
od no_such_od_file >od_out 2>/dev/null; echo "odmiss=$?:$(wc -c < od_out | tr -d ' ')"
printf 'abc\0' | od -S 1 -tx1 >/dev/null 2>/dev/null; echo "odsc=$?"
printf 'a\nb\n' > tsh
{ tac - >/dev/null; cat; } < tsh; echo "tsh=done"
awk 'BEGIN{for(i=1;i<=35000;i++) printf "line%06d\n", i}' > tac300k
cmp <(tac tac300k) <(cat tac300k | tac); echo "tac300k=$?"
"#,
        ],
        0,
        "a,b,\nodrc=1\nodn0=1\nodmiss=1:0\nodsc=1\ntsh=done\ntac300k=0\n",
    );

    // 2. split: auto-extending suffix width, -a exhaustion, --numeric-suffixes=FROM, -e, -n chunks, bundled flags
    w.check(
        &[
            "-c",
            r#"
mkdir -p sp1 sp2 sp3 sp4 sp5
seq 1 92 | split -d -l 1 - sp1/d_
ls sp1/d_89 sp1/d_9000 sp1/d_9001 >/dev/null && echo "dext=ok"
seq 1 652 | split -l 1 - sp2/a_
ls sp2/a_yz sp2/a_zaaa sp2/a_zaab >/dev/null && echo "aext=ok"
seq 1 11 | split -d -a 1 -l 1 - sp3/x_ 2>/dev/null; echo "exh=$?"
printf 'a\nb\n' | split --numeric-suffixes=5 -l 1 - sp4/n_
ls sp4/n_05 sp4/n_06 >/dev/null && echo "nfrom=ok"
printf 'abcdef' | split -n 2/3 -; echo
printf 'a\nb\nc\n' | split -n l/2 - sp5/l_
printf 'a\nb\nc\n' | split -n r/1/2 - | tr '\n' ','; echo
printf '' | split -e -n 3 - sp5/e_
echo "elide=$(ls sp5/e_* 2>/dev/null | wc -l | tr -d ' ')"
"#,
        ],
        0,
        "dext=ok\naext=ok\nexh=1\nnfrom=ok\ncd\na,c,\nelide=0\n",
    );

    // 3. diff: -q binary message, -ru subdir header, Myers shift_boundaries alignment, -q stdin/-i/-w streaming
    w.check(
        &[
            "-c",
            r#"
printf 'a\0b' > db1; printf 'a\0c' > db2
diff -q db1 db2
mkdir -p dr1 dr2; printf 'x\n' > dr1/f; printf 'y\n' > dr2/f
diff -ru dr1 dr2 | head -n 1
printf 'a\nb\nc\nb\nd\n' > dm1; printf 'a\nb\nd\n' > dm2
diff -u dm1 dm2 | grep -E '^(@@|[-+][^-+])'
printf 'Hello  World\n' > dn1; printf 'hello world\n' > dn2
diff -q -i -b dn1 dn2; echo "qib=$?"
printf 'Hello  World\n' | diff -q - dn1; echo "qst=$?"
"#,
        ],
        0,
        "Files db1 and db2 differ\ndiff -ru dr1/f dr2/f\n@@ -1,5 +1,3 @@\n-c\n-b\nqib=0\nqst=0\n",
    );

    // 4. sort & join: 64-bit -n / -nu, -g NaN/inf/non-num, -t multi-char reject, -f/-k2,2/-m; join -i / order check / -z
    w.check(
        &[
            "-c",
            r#"
printf '9007199254740993\n9007199254740992\n9007199254740994\n' | sort -n | tr '\n' ','
echo
printf '9007199254740993\n9007199254740992\n' | sort -nu | wc -l | tr -d ' '
printf 'inf\n-inf\nNaN\nabc\n0\n-1\n1\n' | sort -g | tr '\n' ','
echo
printf 'a\n' | sort -t ab 2>/dev/null; echo "t2=$?"
printf 'b\nA\nc\n' | sort -f | tr '\n' ','
echo
printf '1 z\n2 a\n3 m\n' | sort -k2,2 | tr '\n' '|'
echo
printf '1\n3\n' > sm1; printf '2\n4\n' > sm2; sort -m sm1 sm2 | tr '\n' ','
echo
printf 'Ab 1\n' > ji1; printf 'ab 2\n' > ji2; join -i ji1 ji2
printf 'b 1\na 2\n' > ju1; printf 'a 3\nb 4\n' > ju2
join ju1 ju2 >/dev/null 2>/dev/null; echo "ju=$?"
join --nocheck-order ju1 ju2 >/dev/null 2>/dev/null; echo "jnc=$?"
printf 'a 1\0b 2\0' > jz1; printf 'a x\0b y\0' > jz2; join -z jz1 jz2 | tr '\0' '|'
echo
"#,
        ],
        0,
        "9007199254740992,9007199254740993,9007199254740994,\n2\nabc,NaN,-inf,-1,0,1,inf,\nt2=2\nA,b,c,\n2 a|3 m|1 z|\n1,2,3,4,\nAb 1 2\nju=1\njnc=0\na 1 x|b 2 y|\n",
    );

    // 5. sed, grep, awk, xargs, ls compatibility fixes
    w.check(
        &[
            "-c",
            r#"
printf 'foo\nbar\n' | sed '/foo/i INS' | tr '\n' ','
echo
printf 'a\nb\n' | sed 'N;s/^b/B/M' | tr '\n' ','
echo
printf 'alpha' > sn1; printf 'beta\n' > sn2; sed 's/a/A/' sn1 sn2 | tr '\n' '|'
echo
printf '(alpha)\n-v\nuser@example.com\nc++\n$5\n' | grep -w '(alpha)'
printf 'x -v y\n-vw\n' | grep -Fw -- '-v'
printf 'a\nb\nc\n' | grep -A0 --no-group-separator -e a -e c | tr '\n' ','
echo
printf 'a\nb\nc\n' | grep -A0 --group-separator=SEP -e a -e c | tr '\n' ','
echo
printf 'a\nb\na\n' | grep -c '^a$'
awk 'END{print "end"}' no_such_awk_f 2>/dev/null; echo "awkrc=$?"
awk 'BEGIN{print 10000000000000000 + 0}'
printf 'a:b c\n' | awk '{FS=":"; print $1, $2}'
printf 'Hello\n' | awk 'BEGIN{IGNORECASE=1} /hello/{print index("Hello","LO"), split("aXb",p,"x")}'
printf "'unclosed" | xargs echo nope 2>/dev/null; echo "xqu=$?"
printf 'a\nb\n' > xa.txt; xargs -a xa.txt --max-args=1 echo | tr '\n' ','
echo
mkdir -p lsd; printf 'x' > lsd/a.txt; printf 'y' > lsd/b.log
ls -m lsd; ls -Q lsd | tr '\n' ','; echo; ls -I '*.log' lsd
"#,
        ],
        0,
        "INS,foo,bar,\na,B,\nAlpha|betA|\n(alpha)\nx -v y\na,c,\na,SEP,c,\n2\nawkrc=2\n10000000000000000\na:b c\n4 2\nxqu=1\na,b,\na.txt, b.log\n\"a.txt\",\"b.log\",\na.txt\n",
    );

    // 6. Shell language, error recovery (SC-01..21, R-01..12, F12), and fast expansion/regex
    w.write("lib_sc.sh", "libfn() { printf '%s|%s|%s\n' \"${BASH_SOURCE[*]}\" \"${BASH_LINENO[*]}\" \"${FUNCNAME[*]}\"; caller 0; }\n");
    w.write("env_hook.sh", "ENV_HOOK_VAR=loaded\n");
    w.write(
        "script_sc.sh",
        r#"
echo before
x=$((1/0)) 2>/dev/null
echo after:$?
echo ${x!} 2>/dev/null
echo after_badsubst:$?
. ./lib_sc.sh
libfn
"#,
    );
    w.check(
        &["script_sc.sh"],
        0,
        "before\nafter:1\nafter_badsubst:1\n./lib_sc.sh script_sc.sh|8 0|libfn main\n8 main script_sc.sh\n",
    );
    w.check(
        &[
            "-c",
            r#"
x=1; declare -n r=x; [[ -R r ]] && test -R r && echo "nref=ok"
! [[ -R x ]] && ! test -R x && echo "plain=ok"
f(){ echo "exp:$1"; }; export -f f; "$BASH" -c 'f ok'
declare -f f | tr '\n' '|'
echo
g(){ local a=1; local | grep -q '^declare -x PATH=' && echo leaked || echo locals_only; }; g
shopt -o -q pipefail; echo "po0=$?"; set -o pipefail; shopt -o -q pipefail; echo "po1=$?"
set +o | grep -q '^set -o pipefail$' && echo "setpo=ok"
set +B; echo {a,b}; set -B; echo {a,b}
shopt -s xpg_echo; printf '<%s>\n' "$(echo 'a\tb')" | grep -q $'\t' && echo "xpg=ok"
shopt -q globasciiranges; echo "gar=$?"
[[ $PPID =~ ^[0-9]+$ && $SRANDOM =~ ^[0-9]+$ ]] && echo "vars=ok"
[[ :$SHELLOPTS: == *:pipefail:* ]] && [[ -n $BASH_EXECUTION_STRING ]] && echo "opts=ok"
SECONDS=100; (( SECONDS >= 100 )) && echo "sec=ok"
(for i in 1 2; do echo $i; break abc 2>/dev/null; echo no; done; echo done); echo "brk=$?"
for i in 1; do (break 2>/dev/null; echo sub_in); done
declare -A h=(["a b"]="x y"); declare -p h
times | wc -l | tr -d ' '
trap 'echo "D:$BASH_COMMAND"' DEBUG; z=1; trap - DEBUG
set -T; trap 'echo "R:$?"' RETURN; rf(){ return 4; }; rf; echo "rf=$?"; trap - RETURN; set +T
echo one two >/dev/null; y=abc; echo "u=[$_]"
command_not_found_handle(){ echo "cnf:$*"; return 127; }; no_such_cmd_xyz a b; echo "cnfrc=$?"
printf 'hi\n' | { read -r -e -i init v; echo "ri=$v"; }
trap 'echo hi' INT; trap -p INT | wc -l | tr -d ' '; trap - INT
printf '%d' '' >/dev/null 2>/dev/null; echo "pf0=$?"
s=abracadabra; echo "${s//a/X}|${s/#ab/Z}|${s/%ra/Q}|${s#*b}|${s%b*}|${s%%b*}|${s%*b}"
shopt -u nocasematch; [[ abc =~ ^ABC$ ]]; echo "re0=$?"
shopt -s nocasematch; [[ abc =~ ^ABC$ ]]; echo "re1=$?"
"#,
        ],
        0,
        concat!(
            "nref=ok\nplain=ok\nexp:ok\n",
            "f () |{ |    echo \"exp:$1\"|}|\n",
            "locals_only\npo0=1\npo1=0\nsetpo=ok\n",
            "{a,b}\na b\nxpg=ok\ngar=0\nvars=ok\nopts=ok\nsec=ok\n",
            "1\nbrk=2\nsub_in\n",
            "declare -A h=([\"a b\"]=\"x y\" )\n",
            "2\n",
            "D:z=1\nD:trap - DEBUG\n",
            "R:0\nrf=4\n",
            "u=[]\n",
            "cnf:no_such_cmd_xyz a b\ncnfrc=127\n",
            "ri=hi\n1\npf0=1\n",
            "XbrXcXdXbrX|Zracadabra|abracadabQ|racadabra|abracada|a|abracadabra\n",
            "re0=1\nre1=0\n",
        ),
    );
    w.check_env(
        &["-c", "echo \"hook=$ENV_HOOK_VAR\""],
        &[("BASH_ENV", "env_hook.sh")],
        0,
        "hook=loaded\n",
    );
}

#[test]
fn v109_post_audit_regressions() {
    let w = Work::new();

    // 1. P0 xargs batching & OS command-line limit, in-proc echo/applets, checkhash, mv --backup, cp flags
    std::fs::create_dir_all(w.0.join("ch1")).unwrap();
    std::fs::create_dir_all(w.0.join("ch2")).unwrap();
    w.write("ch1/mych", "#!/bin/sh\necho A\n");
    w.write("ch2/mych", "#!/bin/sh\necho B\n");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for rel in ["ch1/mych", "ch2/mych"] {
            std::fs::set_permissions(w.0.join(rel), std::fs::Permissions::from_mode(0o755)).unwrap();
        }
    }
    w.check(
        &[
            "-c",
            r#"
seq 100000 109999 | xargs echo | wc -c | tr -d ' '
seq 1 12000 | xargs -n 6000 echo | wc -c | tr -d ' '
PATH="$PWD/ch1:$PWD/ch2:$PATH"
shopt -s checkhash
mych >/dev/null
rm -f ch1/mych
mych
printf 'a\n' > m1; printf 'b\n' > m2; mv --backup=numbered m1 m2; ls m2* | sort | tr '\n' ','
echo
printf 'c\n' > m3; mv -b m3 m2; ls m2* | sort | tr '\n' ','
echo
printf 'd\n' > m4; mv -n --backup=simple m4 m2 2>/dev/null; echo "mvnb=$?"
printf 's\n' > c1; printf 'd\n' > c2
cp --update=none-fail c1 c2 2>/dev/null; echo "cpnf=$?"
cp -n --update=none-fail c1 c2 2>/dev/null; echo "cpnnf=$?"
cp --preserve=bogus c1 c3 2>/dev/null; echo "cppb=$?"
"#,
        ],
        0,
        "70000\n60894\nB\nm2,m2.~1~,\nm2,m2.~1~,m2.~2~,\nmvnb=1\ncpnf=1\ncpnnf=0\ncppb=1\n",
    );

    // 2. awk gawk extensions (BEGINFILE/ENDFILE, gensub, strtonum, asort/asorti, patsplit, scalar-as-array)
    //    and built-in jq duplicate --arg precedence + wide object lookup
    w.check(
        &[
            "-c",
            r#"
awk 'BEGIN {
  print strtonum("0x10"), strtonum("012"), strtonum("08"), strtonum(" 012"), strtonum("-0x1a")
  print gensub(/([a-z]+)([0-9]+)/, "\\2-\\1", 2, "abc123def456")
  print gensub(/([a-z]+)([0-9]+)/, "\\2-\\1-&", "g", "abc123 def456")
  n = patsplit("foo=12, bar=34", a, /[a-z]+=[0-9]+/, seps)
  print n, a[1], a[2], "|" seps[1] "|"
  split("10 2 b a 1", b, " ")
  m = asort(b, c); s=""; for(i=1;i<=m;i++) s=s c[i] ","; print m, s
  delete d; d["b"]=1; d["10"]=2; d["2"]=3; d["a"]=4
  m = asorti(d, e); s=""; for(i=1;i<=m;i++) s=s e[i] ","; print m, s
  m = asorti(d, e2, "@val_num_desc"); s=""; for(i=1;i<=m;i++) s=s e2[i] ","; print m, s
}'
printf 'x\ny\n' > bf1.txt
awk 'BEGINFILE{print "BF:" FILENAME ":" ERRNO; if (ERRNO != "") nextfile} {print "R:" FNR ":" $0} ENDFILE{print "EF:" FILENAME ":" FNR}' no_such_bf.txt bf1.txt | sed 's/:No such file.*/:ERR/'
awk 'BEGIN{print a; a[1]=2}' 2>/dev/null; echo "saa=$?"
FLASH_SH_JQ=builtin jq -n --arg a 1 --arg a 2 '$a'
"#,
        ],
        0,
        concat!(
            "16 10 8 12 0\n",
            "abc123456-def\n",
            "123-abc-abc123 456-def-def456\n",
            "2 foo=12 bar=34 |, |\n",
            "5 1,2,10,a,b,\n",
            "4 10,2,a,b,\n",
            "4 a,2,10,b,\n",
            "BF:no_such_bf.txt:ERR\n",
            "BF:bf1.txt:\n",
            "R:1:x\n",
            "R:2:y\n",
            "EF:bf1.txt:2\n",
            "\nsaa=2\n",
            "\"1\"\n",
        ),
    );

    // 3. Shell compatibility fixes (readonly -f, wait -n -p array, read -a, source args, localvar_inherit,
    //    IFS emit_list, lastpipe+set -m, [[ =~ ]] bad regex rc=2, param-transform, file EXIT trap,
    //    nameref arith subscript, printf %.Nq/%.NQ, here-string NUL)
    w.write("src_args.sh", "set -- inner1 inner2\n");
    w.write(
        "file_exit_trap.sh",
        "set -e\ntrap 'printf \"<cleanup:%d>\\n\" \"$?\"' EXIT\n{ false; } >captured\n",
    );
    w.check(&["file_exit_trap.sh"], 1, "");
    w.check(&["-c", "cat captured"], 0, "<cleanup:1>\n");
    w.check(
        &[
            "-c",
            r#"
f(){ echo old; }; readonly -f f
f(){ echo new; } 2>/dev/null; echo "rodef=$?"
unset -f f 2>/dev/null; echo "rouns=$?"
f
a=(keep0 keep1); wait -n -p 'a[1]' 2>/dev/null; echo "wrc=$? a1=${a[1]}"
readonly -a ra=(x); read -a ra <<< "y" 2>/dev/null; echo "rra=$?"
declare -A aa=(); read -a aa <<< "y" 2>/dev/null; echo "raa=$?"
sf(){ . ./src_args.sh extra; echo "sf=$#:$*"; }; sf one two
shopt -s localvar_inherit; lv=outer; lvf(){ local lv=inner; echo "lv1=$lv"; }; lvf; lvf2(){ local lv; echo "lv2=$lv"; }; lvf2
IFS=:; set -- a b; printf '[%s]' ${u:-$@}; echo
set -m; shopt -s lastpipe; lp=orig; printf 'chg\n' | read lp; echo "lpm=$lp"; set +m
[[ a =~ [ && 1 == 1 ]]; echo "reand=$?"
[[ ! (a =~ [) ]]; echo "renot=$?"
[[ a =~ [ || 1 == 1 ]]; echo "reor1=$?"
[[ a =~ [ || 0 == 1 ]]; echo "reor0=$?"
[[ 0 == 1 || a =~ [ ]]; echo "reor2=$?"
declare -i ui; printf '<%s>\n' "${ui[@]@a}"
(set -u; arr=(x); echo "${arr[2]@a}") 2>/dev/null; echo "at_u=$?"
a=(10 20); declare -n r='a[1]'; i=0; echo "nr=$(( r[i++] += (i+=1) ))" 2>/dev/null
printf '<%.3q>|<%s>|<%s>\n' 'a b c' "$(printf '%.2Q' 'ab cd')" "$(printf '%.3Q' 'a b cd')"
read -r hs <<< $'hi\x00there'; echo "hs=<$hs>"
"#,
        ],
        0,
        concat!(
            "rodef=1\nrouns=1\nold\n",
            "wrc=127 a1=keep1\n",
            "rra=1\nraa=1\n",
            "sf=2:one two\n",
            "lv1=inner\nlv2=outer\n",
            "[a b]\n",
            "lpm=orig\n",
            "reand=2\nrenot=0\nreor1=0\nreor0=1\nreor2=2\n",
            "<i>\n",
            "at_u=1\n",
            "nr=2\n",
            "<a\\ >|<ab>|<a\\ b>\n",
            "hs=<hi>\n",
        ),
    );

    // 4. Applet compatibility fixes (sed F/RHS backref/s-flags, mkdir/rmdir, mktemp -u, du, realpath,
    //    touch DST, cmp, paste dir, nl -d UTF-8, od -S -N, tr, cut, shuf, wc, uniq, seq)
    w.check(
        &[
            "-c",
            r#"
printf 'a\n' > sf1; sed -n 'F;p' sf1
printf 'aa\n' | sed 's/a/[\1]/' 2>/dev/null; echo "sbref=$?"
printf 'aa\n' | sed 's/a/X/0' 2>/dev/null; echo "s0=$?"
printf 'aa\n' | sed 's/a/X/gg' 2>/dev/null; echo "sgg=$?"
mkdir -pv mdir/sub/
rmdir -pv mdir/sub/
mkdir -p rdot/sub; rmdir -p rdot/./sub 2>/dev/null; echo "rdot=$?"; test -d rdot && echo "rdot_kept=1"
mkdir -p duT/sub; printf 'abc' > duT/a; printf 'abc' > duT/sub/b; printf '12345' > duT/x.tmp
du -bs duT
du -b --exclude='*.tmp' duT | tr '\n' '|'
echo
du -b -t4 duT | tr '\n' '|'
echo
du -s -d0 -b duT 2>/dev/null; echo "dusd0=$?"
printf 'abc' > cL; printf 'abX' > cR
cmp -n 08 cL cR 2>/dev/null; echo "c08=$?"
cmp -n 0b1 cL cR; echo "c0b1=$?"
printf 'abc' | cmp -i 1:0 - -; echo "css=$?"
mkdir -p mkb; printf x > mkb/nd; mktemp -u mkb/nd/pXXX 2>/dev/null; echo "mknd=$?"
printf x > rplain; realpath rplain/. 2>/dev/null; echo "rpdot=$?"
touch -d @1730563200 -m tref; touch -d @1000000000 tf
TZ=America/New_York touch -r tref -d 'UTC 1 day' tf; TZ=UTC date -r tf +%s
mkdir -p pdir; printf 'one\ntwo\n' | paste - pdir 2>/dev/null | tr '\t\n' ':|'; echo "prc=${PIPESTATUS[1]}"
printf '中中\na\n' | LC_ALL=C.UTF-8 nl -d 中 | tr '\n' '|'
echo
printf 'abcdef\0' | od -An --strings=2 -N3
printf 'aaz\n' | tr a '[:upper:]' 2>/dev/null; echo "trm=$?"
printf 'aaz\n' | tr -d '[==]' 2>/dev/null; echo "treq=$?"
printf 'aaz\n' | tr --del a
printf 'abcde\n' | cut -b '1 3' --output-delimiter='|'
printf 'abcde\n' | cut -b '+1' 2>/dev/null; echo "cutp=$?"
printf 'a\nb\nc\0' | cut -f 2 -d $'\n' -s
printf 'a\nb\nc\n' > shf; shuf --head ' 2' shf | wc -l | tr -d ' '
printf 'a\n' > wfa; printf -- '-\0wfa\0' | wc -l --files0-from=- 2>/dev/null | tr '\n' '|'; echo "wcd=${PIPESTATUS[1]}"
printf 'a\xe2\x80\xafb\n' | LC_ALL=C.UTF-8 POSIXLY_CORRECT=1 wc -w | tr -d ' '
printf 'i\nI\n' | LC_ALL=tr_TR.utf8 uniq -ic | wc -l | tr -d ' '
LC_ALL=de_DE.utf8 seq 0 0.5 1 | tr '\n' ','
echo
"#,
        ],
        0,
        concat!(
            "sf1\na\n",
            "sbref=1\ns0=1\nsgg=1\n",
            "mkdir: created directory 'mdir'\nmkdir: created directory 'mdir/sub/'\n",
            "rmdir: removing directory, 'mdir/sub/'\nrmdir: removing directory, 'mdir'\n",
            "rdot=1\nrdot_kept=1\n",
            "11\tduT\n",
            "3\tduT/sub|6\tduT|\n",
            "11\tduT|\n",
            "11\tduT\ndusd0=0\n",
            "c08=2\nc0b1=0\ncss=0\n",
            "mknd=1\nrpdot=1\n",
            "1730631600\n",
            "one:|two:|prc=1\n",
            "|     1\ta|\n",
            "abc\n",
            "trm=1\ntreq=1\nz\n",
            "a|c\ncutp=1\nb\n",
            "2\n",
            "1 wfa|1 total|wcd=1\n",
            "1\n",
            "2\n",
            "0,0,0,5,1,0,\n",
        ),
    );
}

#[test]
fn v1010_upstream_perf_and_compat_regressions() {
    let w = Work::new();

    // 1. xargs -P / --max-procs real concurrency + exit status semantics
    let t0 = std::time::Instant::now();
    w.check(
        &[
            "-c",
            "printf '0.2\\n0.2\\n0.2\\n0.2\\n0.2\\n0.2\\n0.2\\n0.2\\n' | xargs -P 8 -I {} sleep {}",
        ],
        0,
        "",
    );
    let elapsed_p8 = t0.elapsed();
    assert!(
        elapsed_p8 < std::time::Duration::from_millis(1300),
        "xargs -P 8 with 8 x sleep 0.2 must execute concurrently (took {:?})",
        elapsed_p8
    );
    w.check(
        &[
            "-c",
            r#"
seq 1 8 | xargs -P 0 -n 1 echo | sort -n | tr '\n' ','
echo
seq 1 6 | xargs --max-procs=3 -n 1 echo | sort -n | tr '\n' ','
echo
printf '0\n1\n0\n' | xargs -P 3 -I {} sh -c 'exit {}'; echo "st123=$?"
printf '255\n0\n0\n' | xargs -P 2 -I {} sh -c 'exit {}' 2>/dev/null; echo "st124=$?"
"#,
        ],
        0,
        "1,2,3,4,5,6,7,8,\n1,2,3,4,5,6,\nst123=123\nst124=124\n",
    );

    // 2. awk dynamic regex fast paths (simple + complex cyclic) + IGNORECASE + match/sub/gsub
    w.check(
        &[
            "-c",
            r#"
awk 'BEGIN{
    for(i=0;i<300;i++){
        r="^item" i "$"
        if(("item" i) ~ r) exact++
        if(("xitem" i) !~ r) neg++
        rp="^item" i
        if(("item" i "_tail") ~ rp) pref++
        rs=i "$"
        if(("head_" i) ~ rs) suf++
        rc="it" i
        if(("xxit" i "yy") ~ rc) cont++
        rcx="^item(" i "|zz)[0-9]*$"
        if(("item" i) ~ rcx) cpx++
    }
    print exact, neg, pref, suf, cont, cpx
    print ("abc" ~ ""), ("" ~ "^$"), ("a" ~ "^$"), ("a\nb" ~ "^a$")
    IGNORECASE=1
    print ("AbC" ~ "^abc$"), ("abCdef" ~ "^abc"), ("xyzABC" ~ "abc$"), ("xxAbCyy" ~ "abc")
    r_lit="abc"
    print match("xxAbCyy", r_lit, m), RSTART, RLENGTH, m[0], m[0,"start"], m[0,"length"]
    s="fooBarFOO"
    n=gsub("foo", "[&]", s)
    print n, s
}'
"#,
        ],
        0,
        "300 300 300 300 300 300\n1 1 0 0\n1 1 1 1\n3 3 3 AbC 3 3\n2 [foo]Bar[FOO]\n",
    );

    // 3. Shell [[ =~ ]] dynamic regex fast paths, BASH_REMATCH, nocasematch, and >16 cyclic patterns
    w.check(
        &[
            "-c",
            r#"
n=0
for ((i=0;i<40;i++)); do
    r="^item${i}$"
    [[ item${i} =~ $r ]] && [[ "${BASH_REMATCH[0]}" == "item${i}" ]] && ((n++))
done
[[ nope =~ ^item0$ ]]; echo "n=$n rm=${#BASH_REMATCH[@]}"
shopt -s nocasematch
r="^AbC$"
[[ aBc =~ $r ]]; echo "ic=$?:${BASH_REMATCH[0]}"
r="([0-9]+)-([a-z]+)"
[[ "x 42-Foo y" =~ $r ]]; echo "cap=$?:${BASH_REMATCH[0]}|${BASH_REMATCH[1]}|${BASH_REMATCH[2]}"
bad='['; [[ abc =~ $bad ]] 2>/dev/null; echo "bad=$?"
"#,
        ],
        0,
        "n=40 rm=0\nic=0:aBc\ncap=0:42-Foo|42|Foo\nbad=2\n",
    );

    // 4. awk O(1) function dispatch, pooled frames, local slots, recursion, array-ref, untyped-to-array, length
    w.check(
        &[
            "-c",
            r#"
awk '
function fib(n){ if (n < 2) return n; return fib(n-1) + fib(n-2) }
function shadow(x, y){ x = x + 10; y = 99; return x + y }
function mkarr(a){ a["k"] = "ok" }
function sumarr(a,   k, t){ for (k in a) t += a[k]; return t }
BEGIN{
    x = 5; y = 7
    print fib(10), shadow(1), x, y
    mkarr(u)
    print u["k"]
    b[1]=10; b[2]=20; print sumarr(b), length(b), length("abcdef")
}'
"#,
        ],
        0,
        "55 110 5 7\nok\n30 2 6\n",
    );

    // 5. awk in-place append for pure user functions vs impure side-effecting function + aliasing + sprintf
    w.check(
        &[
            "-c",
            r#"
awk '
function pure_a(){ return "a" }
function pure_id(v){ return v }
function impure_mut(){ s = "MUT"; return "X" }
BEGIN{
    s = ""
    for(i=0;i<5000;i++) s = s pure_a()
    a["k"] = ""
    for(i=0;i<5000;i++) a["k"] = a["k"] pure_a()
    t = "ab"
    t = t pure_id(t)
    sp = ""
    for(i=0;i<100;i++) sp = sp sprintf("%s", "z")
    s2 = "OLD"
    s = "OLD"
    s = s impure_mut()
    print length(s2), length(a["k"]), t, length(sp), s
}'
"#,
        ],
        0,
        "3 5000 abab 100 OLDX\n",
    );
}

#[test]
fn common_scenarios_fastpaths_regressions() {
    let w = Work::new();

    // 1. awk print / printf / sprintf fast paths (including side-effecting OFS, missing fields, formats)
    w.check(
        &[
            "-c",
            r#"
printf 'a,b,10\nx,y,20\n' | awk -F, '{print $1, $3; printf "%s=%s|%d|%u|%%\n", $1, $9, $3, $3}'
awk 'BEGIN{
    OFS="-"
    print "a", (OFS=":"), "b"
    printf "%s %d %i %u %.2f [%4s] [%-4d] %%\n", "hi", -7, 3.9, 42, 3.14159, "ok", 9
    print sprintf("%s:%d", "k", -0.0)
}'
printf 'hello\n\nworld\n' | awk '{print}'
"#,
        ],
        0,
        "a 10\na=|10|10|%\nx 20\nx=|20|20|%\na:::b\nhi -7 3 42 3.14 [  ok] [9   ] %\nk:0\nhello\n\nworld\n",
    );

    // 2. base64 -d block LUT + strict padding validation + -i ignore garbage
    w.check(
        &[
            "-c",
            r#"
for s in "" "a" "ab" "abc" "abcd" "hello world 0123456789"; do
    printf '%s' "$s" | base64 -w 4 | base64 -d
    printf '|'
done
printf '\n'
printf 'aGVs!@#bG8=\r\n' | base64 -di; printf '\n'
printf 'AB==' | base64 -d >/dev/null 2>&1; echo "bad1=$?"
printf 'YWJ=' | base64 -d >/dev/null 2>&1; echo "bad2=$?"
printf 'A' | base64 -d >/dev/null 2>&1; echo "bad3=$?"
"#,
        ],
        0,
        "|a|ab|abc|abcd|hello world 0123456789|\nhello\nbad1=1\nbad2=1\nbad3=1\n",
    );

    // 3. tr specialized loops (translate-only, single-byte -d, multi-byte -d, squeeze-only, combined)
    w.check(
        &[
            "-c",
            r#"
printf 'Hello, World! 123\n' | tr 'a-z' 'A-Z'
printf 'a\r\nb\r\nc\r' | tr -d '\r'; printf '\n'
printf 'abcdefghi\n' | tr -d 'aei'
printf 'banana\n' | tr -cd 'a'; printf '\n'
printf '  a   b    c  \n' | tr -s ' '
printf 'aa  bb   cc\n' | tr -ds 'a' ' '
"#,
        ],
        0,
        "HELLO, WORLD! 123\na\nb\nc\nbcdfgh\naaa\n a b c \n bb cc\n",
    );

    // 4. md5sum RFC 1321 vectors
    w.check(
        &[
            "-c",
            r#"
printf '' | md5sum | awk '{print $1}'
printf 'abc' | md5sum | awk '{print $1}'
"#,
        ],
        0,
        "d41d8cd98f00b204e9800998ecf8427e\n900150983cd24fb0d6963f7d28e17f72\n",
    );

    // 5. Shell prefix/suffix parameter expansion fast paths
    w.check(
        &[
            "-c",
            r#"
p='src/applets/awk.rs'
echo "${p##*/}|${p#*/}|${p%/*}|${p%%/*}|${p%.rs}|${p%%.*}|${p#src/}"
u='路径/目录/文件.tar.gz'
echo "${u##*/}|${u#*/}|${u%.*}|${u%%.*}|${u%.gz}"
o='abc'
echo "${o#ab*bc}|${o%ab*bc}|${o#*}|${o##*}|${o%*}|${o%%*}"
q='a*b.txt'
echo "${q#"a*"}|${q%'*b.txt'}|${q#a?b}|${q%.[a-z][a-z][a-z]}"
"#,
        ],
        0,
        "awk.rs|applets/awk.rs|src/applets|src|src/applets/awk|src/applets/awk|applets/awk.rs\n文件.tar.gz|目录/文件.tar.gz|路径/目录/文件.tar|路径/目录/文件|路径/目录/文件.tar\nabc|abc|abc||abc|\nb.txt|a|.txt|a*b\n",
    );

    // 6. sed -n range print fast path (A,Bp, Np, b<a, A,+Np, A,$p, unterminated, stdin drain, missing file)
    w.check(
        &[
            "-c",
            r#"
printf '1\n2\n3\n4\n5\n' > f.txt
sed -n '2,4p' f.txt | tr '\n' ','; echo
sed -n '3p' f.txt | tr '\n' ','; echo
sed -n '4,2p' f.txt | tr '\n' ','; echo
sed -n '2,+2p' f.txt | tr '\n' ','; echo
sed -n '4,$p' f.txt | tr '\n' ','; echo
sed -n '99,100p' f.txt | wc -l
{ sed -n '2,3p'; cat; } < f.txt | tr '\n' ','; echo
printf 'a\nb' > u1.txt
printf 'c\n' > u2.txt
printf '[%s]\n' "$(sed -n '2p' u1.txt)"
sed -n '2,3p' u1.txt u2.txt | tr '\n' ',' ; echo
sed -n '1,2p' f.txt no_such_file.txt 2>/dev/null | tr '\n' ','; echo "rc=${PIPESTATUS[0]}"
"#,
        ],
        0,
        "2,3,4,\n3,\n4,\n2,3,4,\n4,5,\n0\n2,3,\n[b]\nb,c,\n1,2,rc=2\n",
    );

    // 7. jq parser & fmt_num / put_str / dump fast paths
    w.check(
        &[
            "-c",
            r#"
printf '%s' '[{"a":1,"active":true,"score":10},{"a":2,"active":false,"score":99},{"a":3,"active":true,"score":-4}]' | jq -c '[.[] | select(.active) | .score] | add'
printf '%s' '{"k":0,"nk":-0,"big":100000000000000000000,"f":1.50,"e":1e2,"s":"hi\"\\\n\u0001\u4e2d","a":1,"a":2}' | jq -c '.'
printf '%s' '-0' | jq -c '[., -., length]'
"#,
        ],
        0,
        "6\n{\"k\":0,\"nk\":-0,\"big\":100000000000000000000,\"f\":1.50,\"e\":1E+2,\"s\":\"hi\\\"\\\\\\n\\u0001中\",\"a\":2}\n[-0,0,-0]\n",
    );
}

#[test]
fn v111_compat_and_perf_regressions() {
    let w = Work::new();

    // 1. Bash 5.3 arithmetic syntax error wording
    w.check(
        &[
            "-c",
            r#"
{ let 'x=1+'; echo "rc=$?"; [[ 1+ -eq 1 ]]; echo "rc=$?"; (echo $((1 2))); (echo $((1 @ 2))); } 2>&1 | sed 's/^[^:]*: line [0-9]*: //'
"#,
        ],
        0,
        "let: x=1+: arithmetic syntax error: operand expected (error token is \"+\")\nrc=1\n[[: 1+: arithmetic syntax error: operand expected (error token is \"+\")\nrc=1\n1 2: arithmetic syntax error in expression (error token is \"2\")\n1 @ 2: arithmetic syntax error: invalid arithmetic operator (error token is \"@ 2\")\n",
    );

    // 2. sed r /dev/stdin, e [cmd], R, W, and regex filter fast paths (/re/d, /re/!d, -n /re/p, -n /re/!p)
    w.check(
        &[
            "-c",
            r#"
echo x > sx.txt
seq 1 4 | { read -r a; sed 'r /dev/stdin' sx.txt; read -r b; echo "r:$a:[$b]"; }
seq 1 4 | { read -r a; sed '1e read q; echo q=$q' sx.txt; read -r b; echo "e:$a:$b"; }
printf 'echo from_pat\n' | sed 'e'
printf 'L1\nL2\n' > sr.txt
printf 'A\nB\nC\n' | sed 'R sr.txt'
printf 'first\nsecond\n' | sed -n 'N;W sw.out'; cat sw.out
printf 'ok1\nERR1\nok2\nERR2' > rf.txt
sed '/ERR/d' rf.txt | tr '\n' ','; echo
sed '/ERR/!d' rf.txt | tr '\n' ','; echo
sed -n '/ERR/p' rf.txt | tr '\n' ','; echo
sed -n '/^ok/p' rf.txt | tr '\n' ','; echo
sed -n '/ERR/!p' rf.txt | tr '\n' ','; echo
"#,
        ],
        0,
        "x\n2\n3\n4\nr:1:[]\nq=2\nx\ne:1:3\nfrom_pat\nA\nL1\nB\nL2\nC\nfirst\nok1,ok2,\nERR1,ERR2\nERR1,ERR2\nok1,ok2,\nok1,ok2,\n",
    );

    // 3. awk FPAT & patsplit POSIX leftmost-longest alternation + split() fast path + a[$k] += x
    w.check(
        &[
            "-c",
            r#"
printf '1,"hello, world",3\n' | awk 'BEGIN{FPAT="([^,]+)|(\"[^\"]+\")"} {print NF, "<"$1">", "<"$2">", "<"$3">"}'
awk 'BEGIN{
  n = patsplit("1,\"a,b\",3", p, "([^,]+)|(\"[^\"]+\")", seps)
  print n, p[1], p[2], p[3], "|" seps[1] "|"
  n = split("a,,b,", x, ",")
  print n, "["x[1]"]["x[2]"]["x[3]"]["x[4]"]"
  a[1] = "p:q:r"
  n = split(a[1], a, ":")
  print n, a[1], a[2], a[3]
  n = split("  foo   bar\tbaz ", w, " ")
  print n, w[1], w[2], w[3]
  IGNORECASE = 1
  n = split("aXbXc", ci, "x")
  print n, ci[1], ci[2], ci[3]
}'
printf 'k1,10\nk2,5\nk1,7\n' | awk -F, '{a[$1]+=$2} END{print a["k1"], a["k2"]}'
"#,
        ],
        0,
        "3 <1> <\"hello, world\"> <3>\n3 1 \"a,b\" 3 |,|\n4 [a][][b][]\n3 p q r\n3 foo bar baz\n3 a b c\n17 5\n",
    );

    // 4. cut -c ASCII fast path & UTF-8 fallback + head reusable buffer across multiple files & stdin seek-back
    w.check(
        &[
            "-c",
            r#"
printf 'abcdefg\n中文测试123\n' | cut -c2-4
printf '1\n2\n3\n' > h1.txt
printf 'a\nb\nc\n' > h2.txt
head -q -n 2 h1.txt h2.txt | tr '\n' ','; echo
{ head -n 2; cat; } < h1.txt | tr '\n' ','; echo
"#,
        ],
        0,
        "bcd\n文测试\n1,2,a,b,\n1,2,3,\n",
    );

    // 5. jq F::Object in-place fast path, empty, Cartesian product, computed key, pretty-print
    w.check(
        &[
            "-c",
            r#"
printf '%s\n%s\n' '{"id":1,"score":10,"extra":true}' '{"id":2,"score":20,"extra":false}' | FLASH_SH_JQ=builtin jq -c '{id, score}'
printf '{"k":"foo","v":9}' | FLASH_SH_JQ=builtin jq -c '{(.k): .v}'
printf 'null' | FLASH_SH_JQ=builtin jq -c '{a: empty, b: 1}'
printf 'null' | FLASH_SH_JQ=builtin jq -c '{a: (1,2), b: (3,4)}' | tr '\n' '|' ; echo
"#,
        ],
        0,
        "{\"id\":1,\"score\":10}\n{\"id\":2,\"score\":20}\n{\"foo\":9}\n{\"a\":1,\"b\":3}|{\"a\":1,\"b\":4}|{\"a\":2,\"b\":3}|{\"a\":2,\"b\":4}|\n",
    );
}

#[test]
fn v111_deep_compat_and_perf_regressions() {
    let w = Work::new();

    // 1. awk dynamic ARGV/ARGC mutation + split() sequential reuse & alias safety
    w.check(
        &[
            "-c",
            r#"
printf 'f1_line\n' > af1.txt
printf 'f2_line\n' > af2.txt
awk 'BEGIN{ARGV[1]=""} {print FILENAME ":" $0}' af1.txt af2.txt
awk 'BEGIN{delete ARGV[1]} {print FILENAME ":" $0}' af1.txt af2.txt
awk 'BEGIN{ARGV[1]="af2.txt"; ARGC=2} {print FILENAME ":" $0}'
printf 'from_stdin\n' | awk 'BEGIN{ARGV[1]=""} {print FILENAME ":" $0}' af1.txt
printf 'from_stdin\n' | awk '{print x ":" $0}' x=42
awk 'BEGIN{
  n1 = split("10,20,30,40", a, ",")
  saved = a[1]
  n2 = split("5,6,7,8", a, ",")
  print n1, n2, saved, a[1] + 100, a[4]
  n3 = split("99,88", a, ",")
  print n3, length(a), ("3" in a), a[1], a[2]
  a["extra"] = "z"
  n4 = split("p:q:r:s:t", a, ":")
  print n4, length(a), ("extra" in a), a[5]
  n5 = split("", a, ",")
  print n5, length(a)
}'
"#,
        ],
        0,
        concat!(
            "af2.txt:f2_line\n",
            "af2.txt:f2_line\n",
            "af2.txt:f2_line\n",
            "-:from_stdin\n",
            "42:from_stdin\n",
            "4 4 10 105 8\n",
            "2 2 0 99 88\n",
            "5 5 0 t\n",
            "0 0\n",
        ),
    );

    // 2. grep BRE/ERE backreferences with -i, -v, -o, -w, -x, -n, -c, multi -e, invalid \2
    w.check(
        &[
            "-c",
            r#"
printf 'aa\nab\nbb\naba\n' | grep '\(.\)\1' | tr '\n' ','; echo
printf 'aa\nab\nbb\naba\n' | grep -E '(.)\1' | tr '\n' ','; echo
printf 'aA\nab\nBb\n' | grep -iE '(.)\1' | tr '\n' ','; echo
printf 'aa\nab\nbb\n' | grep -vE '(.)\1'
printf '11aa22\n' | grep -oE -e '([a-z])\1' -e '([0-9])\1' | tr '\n' ','; echo
printf 'foo aa bar\naaa\n_aa_\n-aa-\n' | grep -wE '(.)\1' | tr '\n' '|'; echo
printf 'aa\naaa\nabab\naba\n' | grep -xE '(.*)\1' | tr '\n' ','; echo
printf 'ab\n' | grep -xE 'a|ab'
printf 'one\ntwo two\nthree\n' | grep -nE '([a-z]+) \1'
printf 'aa\nab\nbb\n' | grep -cE '(.)\1'
printf 'aa\n' | grep -E '(.)\2' 2>/dev/null; echo "bad=$?"
"#,
        ],
        0,
        concat!(
            "aa,bb,\n",
            "aa,bb,\n",
            "aA,Bb,\n",
            "ab\n",
            "11,aa,22,\n",
            "foo aa bar|-aa-|\n",
            "aa,abab,\n",
            "ab\n",
            "2:two two\n",
            "2\n",
            "bad=2\n",
        ),
    );

    // 3. diff -s / --report-identical-files / -qs / -rs / -sb / stdin
    w.check(
        &[
            "-c",
            r#"
printf 'hello\n' > ds1.txt
printf 'hello\n' > ds2.txt
printf 'hello   \n' > ds3.txt
diff -s ds1.txt ds2.txt
diff --report-identical-files -q ds1.txt ds2.txt
diff -sb ds1.txt ds3.txt
diff -s - - </dev/null
mkdir -p dd1 dd2
printf 'same\n' > dd1/a; printf 'same\n' > dd2/a
printf 'left\n' > dd1/b; printf 'right\n' > dd2/b
diff -rqs dd1 dd2; echo "rc=$?"
"#,
        ],
        0,
        concat!(
            "Files ds1.txt and ds2.txt are identical\n",
            "Files ds1.txt and ds2.txt are identical\n",
            "Files ds1.txt and ds3.txt are identical\n",
            "Files - and - are identical\n",
            "Files dd1/a and dd2/a are identical\n",
            "Files dd1/b and dd2/b differ\n",
            "rc=1\n",
        ),
    );

    // 4. sort -t, numeric exact/inexact ties & multi-key mixed exact/inexact PreKey::Num
    w.check(
        &[
            "-c",
            r#"
printf 'r1,b,10\nr2,a,10\nr3,b,2\nr4,a,20\n' | sort -t, -k3,3n | tr '\n' '|' ; echo
printf 'r1,b,10\nr2,a,10\nr3,b,2\nr4,a,20\n' | sort -t, -k2,2 -k3,3nr | tr '\n' '|' ; echo
printf 'k,1000000000000000\nk,1000000000000000.1\nk,999999999999999.9\n' | sort -t, -k1,1 -k2,2n | tr '\n' '|' ; echo
printf 'a,10000000000000000\nb,10000000000000001\n' | sort -u -t, -k2,2n | wc -l | tr -d ' '
printf 'a,10\nb,10\nc,2\n' | sort -u -t, -k2,2n | tr '\n' '|' ; echo
"#,
        ],
        0,
        concat!(
            "r3,b,2|r1,b,10|r2,a,10|r4,a,20|\n",
            "r4,a,20|r2,a,10|r1,b,10|r3,b,2|\n",
            "k,999999999999999.9|k,1000000000000000|k,1000000000000000.1|\n",
            "2\n",
            "c,2|a,10|\n",
        ),
    );

    // 5. sed multi-command fast paths (whole-chunk chained literal g + ping-pong regex/nth/print/capture)
    w.check(
        &[
            "-c",
            r#"
printf 'foo world\nbar\n' | sed -e 's/foo/bar/g' -e 's/bar/BAZ/g' -e 's/world/EARTH/g' | tr '\n' '|' ; echo
printf 'foo' > sm1.txt; printf 'bar' > sm2.txt
sed -e 's/foo/FOO/g' -e 's/bar/BAR/g' sm1.txt sm2.txt | tr '\n' '|' ; echo
printf 'a a a\nb b\n' | sed -e 's/a/X/2' -e 's/X/Y/g' | tr '\n' '|' ; echo
printf 'num 123\ntext\n' | sed -n -e 's/[0-9]\+/[&]/p' -e 's/\[123\]/OK/p' | tr '\n' '|' ; echo
printf 'ab\n' | sed -e 's/^/[/g' -e 's/$/]/g'
"#,
        ],
        0,
        concat!(
            "BAZ EARTH|BAZ|\n",
            "FOO|BAR\n",
            "a Y a|b b|\n",
            "num [123]|num OK|\n",
            "[ab]\n",
        ),
    );
}

#[test]
fn v111_r3_compat_and_perf_regressions() {
    let w = Work::new();

    // 1. awk sprintf/printf zero-alloc integer/string formatting + bitwise + systime/strftime/mktime + sub backslash fix
    w.check(
        &[
            "-c",
            r#"
awk 'BEGIN{
  printf "[%04d][%-5d][%+05d][%#x][%#06X][%o][%4.2s][%-4s]\n", 42, -7, 9, 255, 10, 64, "hello", "hi"
  print sprintf("%s:%04d:%#x", "grp1", 7, 31)
  print and(12, 10), and(15, 7, 3), or(1, 2, 4), xor(12, 10), compl(0), and(compl(1), 7), lshift(1, 4), rshift(32, 2)
  t = mktime("2023 11 14 22 13 20", 1)
  print t, strftime("%Y-%m-%d %H:%M:%S", t, 1), mktime("bad"), (systime() > 1700000000)
  s1 = "abc"; sub(/b/, "\\\\", s1)
  s2 = "abc"; sub(/b/, "\\&", s2)
  s3 = "abc"; sub(/b/, "\\\\&", s3)
  s4 = "abc"; sub(/b/, "\\\\\\&", s4)
  print s1, s2, s3, s4
}'
"#,
        ],
        0,
        concat!(
            "[0042][-7   ][+0009][0xff][0X000A][100][  he][hi  ]\n",
            "grp1:0007:0x1f\n",
            "8 3 7 6 9007199254740991 6 16 8\n",
            "1700000000 2023-11-14 22:13:20 -1 1\n",
            "a\\\\c a&c a\\bc a\\&c\n",
        ),
    );

    // 2. sed GNU s///e evaluation flag (with & without hit, combined with -n / p)
    w.check(
        &[
            "-c",
            r#"
printf 'hello\nnope\nworld\n' | sed -e 's/hello/echo [HI_1]/e' -e 's/world/echo [HI_2]/e'
printf 'hello\nnope\n' | sed -n 's/hello/echo EVAL_P/ep'
"#,
        ],
        0,
        "[HI_1]\nnope\n[HI_2]\nEVAL_P\n",
    );

    // 3. diff -I (--ignore-matching-lines) and -c / -C N (context diff format)
    w.check(
        &[
            "-c",
            r#"
printf 'ts: 100\nbody\n' > di1; printf 'ts: 200\nbody\n' > di2
diff -I '^ts:' di1 di2; echo "i0=$?"
diff -q -I '^ts:' di1 di2; echo "iq=$?"
diff -s -I '^ts:' di1 di2
printf 'ts: 100\nleft\n' > di3; printf 'ts: 200\nright\n' > di4
diff -I '^ts:' -u di3 di4 | grep -E '^(@@|[-+][^-+])'; echo "i1=${PIPESTATUS[0]}"
printf 'a\nb\nc\nd\n' > dc1; printf 'a\nB\nc\nd\ne\n' > dc2
diff -c dc1 dc2 | sed '1,2s/\t.*//'
printf 'a\nb\nc\n' > dd1; printf 'a\nc\n' > dd2
diff -c dd1 dd2 | sed '1,2s/\t.*//'
diff -C 1 dd2 dd1 | sed '1,2s/\t.*//'
"#,
        ],
        0,
        concat!(
            "i0=0\n",
            "iq=0\n",
            "Files di1 and di2 are identical\n",
            "@@ -1,2 +1,2 @@\n",
            "-ts: 100\n",
            "-left\n",
            "+ts: 200\n",
            "+right\n",
            "i1=1\n",
            "*** dc1\n",
            "--- dc2\n",
            "***************\n",
            "*** 1,4 ****\n",
            "  a\n",
            "! b\n",
            "  c\n",
            "  d\n",
            "--- 1,5 ----\n",
            "  a\n",
            "! B\n",
            "  c\n",
            "  d\n",
            "+ e\n",
            "*** dd1\n",
            "--- dd2\n",
            "***************\n",
            "*** 1,3 ****\n",
            "  a\n",
            "- b\n",
            "  c\n",
            "--- 1,2 ----\n",
            "*** dd2\n",
            "--- dd1\n",
            "***************\n",
            "*** 1,2 ****\n",
            "--- 1,3 ----\n",
            "  a\n",
            "+ b\n",
            "  c\n",
        ),
    );

    // 4. jq built-in array & string filters (sort/sort_by/group_by/unique/unique_by/min/max/flatten/reverse/any/all/split/join/etc.)
    w.check(
        &[
            "-c",
            r#"
export FLASH_SH_JQ=builtin
printf '[3,1,2,1]' | jq -c '[sort, unique, reverse, min, max, first, last, nth(2)]'
printf '[{"k":"b","v":2},{"k":"a","v":3},{"k":"b","v":1}]' | jq -c '[(sort_by(.k, .v) | map(.v)), (group_by(.k) | map(length)), (unique_by(.k) | map(.k)), min_by(.v).v, max_by(.v).v]'
printf '[[1,[2,3]],[4]]' | jq -c '[flatten, flatten(1)]'
printf '[1,2,3]' | jq -c '[any(. > 2), all(. > 0), all(. > 1)]'
printf '"Hello,World"' | jq -c '[ascii_downcase, ascii_upcase, startswith("He"), endswith("ld"), ltrimstr("Hello,"), rtrimstr(",World"), (split(",") | join("-"))]'
printf '["42", 7]' | jq -c 'map(tonumber)'
printf '{"a":1,"b":[2,3]}' | jq -c '[contains({"b":[3]}), ([3] | inside([2,3])), ([9] | inside([2,3])), contains({"a":2})]'
"#,
        ],
        0,
        concat!(
            "[[1,1,2,3],[1,2,3],[1,2,1,3],1,3,3,1,2]\n",
            "[[3,1,2],[1,2],[\"a\",\"b\"],1,3]\n",
            "[[1,2,3,4],[1,[2,3],4]]\n",
            "[true,true,false]\n",
            "[\"hello,world\",\"HELLO,WORLD\",true,true,\"World\",\"Hello\",\"Hello-World\"]\n",
            "[42,7]\n",
            "[true,true,false,false]\n",
        ),
    );
}

#[test]
fn v112_perf_goal_regressions() {
    let w = Work::new();

    // 1. awk: dense integer arrays (order, holes, leading-zero string keys, split reuse),
    //    fixed-point %.2f tie-breaking, substr/index/tolower/toupper, ERE gsub, field comparisons.
    w.check(
        &[
            "-c",
            r#"
awk 'BEGIN {
  for (i = 0; i < 5; i++) a[i] = i * 10
  delete a[2]
  a[2] = 99
  s = ""; for (k in a) s = s k ":" a[k] ","
  print "dense_hole=" length(a) "|" s

  b[1] = "one"; b["01"] = "z1"
  print "lead0=" length(b) "|" b[1] "|" b["01"]

  c[5] = "e"; c[2] = "b"; c[8] = "h"
  s = ""; for (k in c) s = s k ","
  print "ooo=" s

  split("10,20,30,40", sp, ",")
  print "sp1=" length(sp) ":" sp[3]
  split("7,8", sp, ",")
  print "sp2=" length(sp) ":" sp[2] ":" (3 in sp)
  sp["x"] = 99
  print "sp3=" length(sp) ":" sp[1] ":" sp["x"]
  split("", sp, ",")
  print "sp4=" length(sp)

  printf "fp=%.2f|%.2f|%.2f|%.2f|%+07.2f|%-7.2f|\n", 0.295, 0.285, 1.255, 0.005, 3.5, 3.5
  idx = 2; st = "abcdef"
  print "sub_ord=" substr(st, idx++, idx) ":" idx
  print "utf8=" index("αβγδ", "γ") "|" tolower("ÄÖÜABC") "|" toupper("äöüabc")
}'
printf 'INFO a INFO\nWARN b\n10,20\n,nonnum\n' | awk -F, '
  { gsub(/INFO/, "OK"); print "g:" $0 }
  $1 > 5 { print "gt:" $1 }
  $2 == "nonnum" { print "eq:" $2 }
  $9 > 0 { print "bad9" }
'
"#,
        ],
        0,
        concat!(
            "dense_hole=5|0:0,1:10,3:30,4:40,2:99,\n",
            "lead0=2|one|z1\n",
            "ooo=5,2,8,\n",
            "sp1=4:30\n",
            "sp2=2:8:0\n",
            "sp3=3:7:99\n",
            "sp4=0\n",
            "fp=0.29|0.28|1.25|0.01|+003.50|3.50   |\n",
            "sub_ord=bcd:3\n",
            "utf8=3|äöüabc|ÄÖÜABC\n",
            "g:OK a OK\n",
            "gt:OK a OK\n",
            "g:WARN b\n",
            "gt:WARN b\n",
            "g:10,20\n",
            "gt:10\n",
            "g:,nonnum\n",
            "eq:nonnum\n",
        ),
    );

    // 2. sed: ASCII & Unicode y/// (dup first-wins, multi-file unterminated), single-match lit,
    //    ^/$ anchors, chunk-safe regex & fixed-prefix capture, dot/POSIX newline safety, addressed s///.
    w.check(
        &[
            "-c",
            r#"
printf 'a世b界c\n' | sed 'y/abc/XYZ/'
printf 'aba\n' | sed 'y/aa/bc/'
printf 'αβ\n' | sed 'y/αβ/ΑΒ/'
printf 'ab' > yf1; printf 'cd\n' > yf2; sed 'y/abcd/ABCD/' yf1 yf2
printf 'INFO 1 INFO\nWARN 2\n' | sed 's/INFO/OK/'
printf 'a\n\nb' | sed 's/^/>/'; printf '\n'
printf 'a\n\nb' | sed 's/$/</'; printf '\n'
printf 'req=12 req=34\nnone\n' | sed -E 's/req=([0-9]+)/id=\1/'
printf 'req=12 req=34\n' | sed -E 's/req=([0-9]+)/id=\1/g'
printf 'a12b a34b\n' | sed -E 's/a([0-9]+)b/[\1]/g'
printf 'L1:err here\nL2:keep\n' | sed 's/:err.*/:OK/'
printf 'a  b\nc\td\n' | sed -E 's/[[:space:]]+/_/g'
printf 'ERROR world world\nINFO world\n' | sed '/ERROR/s/world/EARTH/g'
printf 'ERROR world\nINFO world\n' | sed '/ERROR/!s/world/MOON/g'
"#,
        ],
        0,
        concat!(
            "X世Y界Z\n",
            "bbb\n",
            "ΑΒ\n",
            "AB\nCD\n",
            "OK 1 INFO\nWARN 2\n",
            ">a\n>\n>b\n",
            "a<\n<\nb<\n",
            "id=12 req=34\nnone\n",
            "id=12 id=34\n",
            "[12] [34]\n",
            "L1:OK\nL2:keep\n",
            "a_b\nc_d\n",
            "ERROR EARTH EARTH\nINFO world\n",
            "ERROR world\nINFO MOON\n",
        ),
    );

    // 3. read multi-variable fast path (single non-ws IFS, trailing single delim, ws IFS, UTF-8, readonly).
    w.check(
        &[
            "-c",
            r#"
for line in '1,2,' '1,2,,' '1,2,3,' ',2' ',' ',,' '1' 'α,β,γ'; do
  IFS=, read -r a b <<< "$line"
  printf '[%s|%s]\n' "$a" "$b"
done
read -r x y z <<< '  p   q   r  s  '
printf '[%s|%s|%s]\n' "$x" "$y" "$z"
(readonly rv=orig; IFS=, read -r a rv <<< '1,2' 2>/dev/null; echo "ro=$?:$a:$rv")
"#,
        ],
        0,
        concat!(
            "[1|2]\n",
            "[1|2,,]\n",
            "[1|2,3,]\n",
            "[|2]\n",
            "[|]\n",
            "[|]\n",
            "[1|]\n",
            "[α|β,γ]\n",
            "[p|q|r  s]\n",
            "ro=1:1:orig\n",
        ),
    );

    // 4. command substitution fast path (echo, printf, basename, dirname, pwd) + side-effect/subshell guardrails.
    w.check(
        &[
            "-c",
            r#"
v=42
echo "$(echo "hi $v")|$(echo -n ok)|$(basename /a/b/file.txt .txt)|$(dirname /a/b/file.txt)"
echo "$(printf '%s=%04d' key 7)|$(printf '%d' -0)|$(printf '%d' 010)|$(printf '%-4s' x)"
x=1; y=$(printf '%n' x); echo "pctn=$x:$y"
echo "sub=$BASH_SUBSHELL:$(echo $BASH_SUBSHELL)"
echo prev >/dev/null; echo "last=$(echo foo bar):$_"
a=0; b=$(echo $((a=99))); echo "arith=$a:$b"
declare -n nr=v; echo "nref=$(echo $nr)"
echo() { printf 'OV:%s\n' "$*"; }; echo "fn=$(echo hi)"; unset -f echo
(set -u; u=$(echo "$UNSET_VAR_V112" 2>/dev/null); echo "nu=$?")
"#,
        ],
        0,
        concat!(
            "hi 42|ok|file|/a/b\n",
            "key=0007|0|8|x   \n",
            "pctn=1:\n",
            "sub=0:1\n",
            "last=foo bar:prev\n",
            "arith=0:99\n",
            "nref=42\n",
            "OV:fn=OV:hi\n",
            "nu=1\n",
        ),
    );

    // 5. jq fast paths ({id,score}, leaf index, map(.score+=1), group_by+add, join) + sort 2-key ties & high precision.
    w.check(
        &[
            "-c",
            r#"
export FLASH_SH_JQ=builtin
printf '{"id":1,"score":5,"x":9}\n{"id":2,"score":10,"x":8}\n' | jq -c '{id, score}'
printf '5\n' | jq -c '{a: .x?}'
printf '[{"score":1},{"x":2}]' | jq -c 'map(.score += 1)'
printf '[{"k":"b","v":2},{"k":"a","v":3},{"k":"b","v":4}]' | jq -c 'group_by(.k) | map({k: .[0].k, t: (map(.v) | add)})'
printf '[1, -0, 2.5, null, true, "hi"]' | jq -r 'join(",")'
printf 'a,g2,10\nb,g1,10000000000000000001\nc,g1,10000000000000000002\nd,g2,2\ne,g2,10.0\nonly1\n' | sort -t, -k2,2 -k3,3nr
"#,
        ],
        0,
        concat!(
            "{\"id\":1,\"score\":5}\n",
            "{\"id\":2,\"score\":10}\n",
            "[{\"score\":2},{\"x\":2,\"score\":1}]\n",
            "[{\"k\":\"a\",\"t\":3},{\"k\":\"b\",\"t\":6}]\n",
            "1,-0,2.5,,true,hi\n",
            "only1\n",
            "c,g1,10000000000000000002\n",
            "b,g1,10000000000000000001\n",
            "a,g2,10\n",
            "e,g2,10.0\n",
            "d,g2,2\n",
        ),
    );
}

#[test]
fn v112_perf_r2_and_compat_regressions() {
    let w = Work::new();

    // 1. awk: -0.0 formatting, gsub/gensub empty-match, POSIX leftmost-longest alternation,
    //    length(toupper/tolower/substr) including Unicode expansion (ß -> SS), index, and a[$1]=$2.
    w.check(
        &[
            "-c",
            r#"
awk 'BEGIN{printf "%.2f|%.0f|%.2e|%.2g|%d\n", -0.0, -0.0, -0.0, -0.0, -0.0}'
awk 'BEGIN{s="ab"; n=gsub(/x*/, "-", s); print n, s; t="a"; m=gsub(/a*/, "X", t); print m, t}'
awk 'BEGIN{print gensub(/x*/, "-", "g", "ab")}'
printf 'aa\nabcd\n' | awk '{print match($0, /a|aa|ab|abcd/), RSTART, RLENGTH}'
printf 'aa\n' | awk '{s=$0; sub(/(a|aa)/, "<&>", s); print s; print gensub(/(a|aa)/, "<\\1>", "g", $0)}'
printf 'id1,grp4,10,HelloWorld\nid2,grp9,20,ß\n' | awk -F, '{print length(toupper($2)), length(tolower($4)), length(toupper($4)), length(substr($4,2,5)), index($0,"grp4")}'
printf 'k1,v1\nk2,v2\n' > j1.csv
printf 'k1,w1\nk3,w3\nk2,w2\n' > j2.csv
awk -F, 'NR==FNR{a[$1]=$2; next} $1 in a{print $1, a[$1], $2}' j1.csv j2.csv
"#,
        ],
        0,
        concat!(
            "-0.00|-0|-0.00e+00|-0|0\n",
            "3 -a-b-\n",
            "1 X\n",
            "-a-b-\n",
            "1 1 2\n",
            "1 1 4\n",
            "<aa>\n",
            "<aa>\n",
            "4 10 10 5 5\n",
            "4 1 2 0 0\n",
            "k1 v1 w1\n",
            "k2 v2 w2\n",
        ),
    );

    // 2. sed & grep: POSIX leftmost-longest alternation + grep -o whole-buf fast path.
    w.check(
        &[
            "-c",
            r#"
printf 'aa\nabcd\n' | sed -E 's/(a|aa)/<\1>/g'
printf 'aa\nabcd\n' | sed -E 's/a|aa|ab|abcd/[&]/g'
printf 'aa\nabcd\n' | sed -E '/a/s/a|aa/X/g'
printf 'aa\nabcd\n' | grep -Eo 'a|aa|ab|abcd'
printf 'abc\n' | grep -Eo 'a(b|bc)'
printf 'user=u1 user=u22\nno match\nuser=u333' | grep -oE 'user=u[0-9]+'
"#,
        ],
        0,
        concat!(
            "<aa>\n<a>bcd\n",
            "[aa]\n[abcd]\n",
            "X\nXbcd\n",
            "aa\nabcd\n",
            "abc\n",
            "user=u1\nuser=u22\nuser=u333\n",
        ),
    );

    // 3. read readonly variable semantics (status 2 for non-last, 1 for last/only/-a, no `read: ` prefix).
    w.check(
        &[
            "-c",
            r#"
(readonly a=old; b=prev; read -r a b <<< 'x y' 2>e1; rc=$?; err=$(<e1); echo "nonlast=$rc:$a:$b"; case "$err" in *"read: "*) echo BAD_PFX;; *"a: readonly variable"*) echo OK_ERR;; esac)
(readonly b=old; a=prev; read -r a b <<< 'x y' 2>e2; rc=$?; err=$(<e2); echo "last=$rc:$a:$b"; case "$err" in *"read: "*) echo BAD_PFX;; *"b: readonly variable"*) echo OK_ERR;; esac)
(readonly arr=old; read -r -a arr <<< 'x y' 2>e3; rc=$?; err=$(<e3); echo "arr=$rc"; case "$err" in *"read: "*) echo BAD_PFX;; *"arr: readonly variable"*) echo OK_ERR;; esac)
(read -r 1bad <<< 'x' 2>e4; rc=$?; err=$(<e4); echo "inv=$rc"; case "$err" in *"read: \`1bad': not a valid identifier"*) echo OK_INV;; esac)
"#,
        ],
        0,
        concat!(
            "nonlast=2:old:prev\n",
            "OK_ERR\n",
            "last=1:x:old\n",
            "OK_ERR\n",
            "arr=1\n",
            "OK_ERR\n",
            "inv=1\n",
            "OK_INV\n",
        ),
    );

    // 4. [[ =~ ]] POSIX leftmost-longest alternation + BASH_REMATCH in-place reuse & truncation.
    w.check(
        &[
            "-c",
            r#"
[[ aa =~ (a|aa) ]]; echo "${BASH_REMATCH[0]}:${BASH_REMATCH[1]}"
[[ abcd =~ (ab|abc|abcd) ]]; echo "${BASH_REMATCH[0]}:${BASH_REMATCH[1]}"
[[ foobar =~ foo(ba|bar)? ]]; echo "${BASH_REMATCH[0]}:${BASH_REMATCH[1]}"
[[ a1b2 =~ (a)([0-9])(b)([0-9]) ]]; echo "len=${#BASH_REMATCH[@]}:${BASH_REMATCH[4]}"
[[ user=u42 =~ user=u([0-9]+) ]]; echo "len=${#BASH_REMATCH[@]}:${BASH_REMATCH[1]}:${BASH_REMATCH[4]}"
[[ nomatch =~ xyz ]]; echo "len=${#BASH_REMATCH[@]}"
"#,
        ],
        0,
        concat!(
            "aa:aa\n",
            "abcd:abcd\n",
            "foobar:bar\n",
            "len=5:2\n",
            "len=2:42:\n",
            "len=0\n",
        ),
    );

    // 5. Unterminated heredoc EOF warning in both -n (noexec) and normal execution.
    let o_n = w.check(&["-n", "-c", "cat <<END\nbody\n"], 0, "");
    let err_n = String::from_utf8_lossy(&o_n.stderr);
    assert!(
        err_n.contains("line 2: warning: here-document at line 1 delimited by end-of-file (wanted `END')"),
        "unexpected -n heredoc stderr: {err_n:?}"
    );
    let o_r = w.check(&["-c", "cat <<END\nbody\n"], 0, "body\n");
    let err_r = String::from_utf8_lossy(&o_r.stderr);
    assert!(
        err_r.contains("line 2: warning: here-document at line 1 delimited by end-of-file (wanted `END')"),
        "unexpected run heredoc stderr: {err_r:?}"
    );

    // 6. Live < <(cmd) process substitution streaming pipe + read -t timeout (142).
    w.check(
        &[
            "-c",
            r#"
read -r -t 0.05 x < <(sleep 0.3)
echo "timeout_rc=$? x=<$x>"
cat < <(printf 'line1\nline2\n')
"#,
        ],
        0,
        "timeout_rc=142 x=<>\nline1\nline2\n",
    );

    // 7. cut UTF-8 / field fast paths, fold chunked fast path, and tr -s single-byte squeeze.
    w.check(
        &[
            "-c",
            r#"
printf '你好世界abcdef\nshort\ncafé résumé' | cut -c1-4,7-9 --output-delimiter='|'
printf 'a,b,c,d\nno_delim\ne,f,g\n' | cut -d, -f1,3 -s
printf 'abcdefghij\n12345' | fold -w 4
printf 'hello world foo bar\n' | fold -s -w 10
printf 'a\tb\bc\rd\n' | fold -w 8
printf '   a   b    c   \n' | tr -s ' '
"#,
        ],
        0,
        concat!(
            "你好世界|cde\n",
            "shor\n",
            "café|ésu\n",
            "a,c\n",
            "e,g\n",
            "abcd\nefgh\nij\n1234\n5",
            "hello \nworld foo \nbar\n",
            "a\t\nb\x08c\rd\n",
            " a b c \n",
        ),
    );
}

#[test]
fn v113_deep_common_perf_regressions() {
    let w = Work::new();

    // 1. seq -f integer fast path & general format batching (crossing 10^6 %g boundary, signs, width, #, %%).
    w.check(
        &[
            "-c",
            r#"
seq -f 'item_%06g' 999998 1000002
seq -s ',' -f '%+06g' -2 1 2
seq -s ',' -f '%-6g' -2 1 2
seq -s ',' -f '% 6g' -2 1 2
seq -s ',' -f '%#.0f' 1 2
seq -s ',' -f '%.0f%%' 1 2
seq -s ',' -f '%.2f' 1 2
"#,
        ],
        0,
        concat!(
            "item_999998\n",
            "item_999999\n",
            "item_01e+06\n",
            "item_01e+06\n",
            "item_01e+06\n",
            "-00002,-00001,+00000,+00001,+00002\n",
            "-2    ,-1    ,0     ,1     ,2     \n",
            "    -2,    -1,     0,     1,     2\n",
            "1.,2.\n",
            "1%,2%\n",
            "1.00,2.00\n",
        ),
    );

    // 2. od byte/LUT stack formatting, chunked duplicate '*' compression, -v, -j/-N, big-endian, multi-format & -tx1z.
    w.check(
        &[
            "-c",
            r#"
printf 'hello\x00\x01\xff' | od -An -tx1
printf 'ABCD' | od -An --endian=big -tx2
printf 'ABCD' | od -An -to2
printf 'ABCD' | od -An -td1
printf 'ABCD' | od -An -tu4
printf 'A\n\t\x7f' | od -An -tc
printf 'hi\n' | od -tx1z
printf 'AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA' | od -tx1
printf 'AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA' | od -v -An -tx1
printf '0123456789' | od -j 2 -N 4 -An -tx1
"#,
        ],
        0,
        concat!(
            " 68 65 6c 6c 6f 00 01 ff\n",
            " 4142 4344\n",
            " 041101 042103\n",
            "   65   66   67   68\n",
            " 1145258561\n",
            "   A  \\n  \\t 177\n",
            "0000000 68 69 0a                                         >hi.<\n",
            "0000003\n",
            "0000000 41 41 41 41 41 41 41 41 41 41 41 41 41 41 41 41\n",
            "*\n",
            "0000060\n",
            " 41 41 41 41 41 41 41 41 41 41 41 41 41 41 41 41\n",
            " 41 41 41 41 41 41 41 41 41 41 41 41 41 41 41 41\n",
            " 32 33 34 35\n",
        ),
    );

    // 3. wc LUT word counting (ASCII, UTF-8, C locale 0xa0 POSIX vs non-POSIX) & parallel multi-file ordering (>= 32 files + errors).
    let mut wc_args = Vec::new();
    for i in 0..40 {
        let name = format!("wc_{:02}.txt", i);
        if i == 17 {
            // Leave missing to verify error ordering in parallel path.
            wc_args.push(name);
            continue;
        }
        let body = "one two three\n".repeat(i % 5 + 1);
        w.write(&name, &body);
        wc_args.push(name);
    }
    fs::create_dir(w.0.join("wc_dir")).unwrap();
    wc_args.insert(30, "wc_dir".to_string());
    let wc_cmd = format!(
        r#"
printf '  hello   world\tfoo\nbar\nbaz  ' | wc -lwc
printf '你好 世界  test\n' | wc -w
printf 'a\xa0b\n' | LC_ALL=C wc -w
printf 'a\xa0b\n' | LC_ALL=C POSIXLY_CORRECT=1 wc -w
wc -l {} 2>wc_err.txt
rc=$?
echo "wc_rc=$rc"
grep -c 'wc_17.txt' wc_err.txt
grep -c 'wc_dir' wc_err.txt
"#,
        wc_args.join(" ")
    );
    let out_wc = Command::new(env!("CARGO_BIN_EXE_flash-sh"))
        .args(["-c", &wc_cmd])
        .env_remove("FLASH_SH_APPLET")
        .env("FLASH_SH_JQ", "builtin")
        .current_dir(&w.0)
        .output()
        .unwrap();
    assert_eq!(out_wc.status.code(), Some(0));
    let wc_s = String::from_utf8_lossy(&out_wc.stdout);
    let mut wc_lines = wc_s.lines();
    assert_eq!(wc_lines.next().unwrap().split_whitespace().collect::<Vec<_>>(), vec!["2", "5", "29"]);
    assert_eq!(wc_lines.next().unwrap().trim(), "3");
    assert_eq!(wc_lines.next().unwrap().trim(), "2");
    assert_eq!(wc_lines.next().unwrap().trim(), "1");
    // Verify exact ordering for parallel wc -l output (40 files + 1 dir + total, skipping missing wc_17.txt).
    let mut expected_total = 0usize;
    for item in &wc_args {
        if item == "wc_17.txt" {
            continue;
        }
        let line = wc_lines.next().unwrap();
        let parts: Vec<&str> = line.split_whitespace().collect();
        if item == "wc_dir" {
            assert_eq!(parts, vec!["0", "wc_dir"]);
        } else {
            let idx: usize = item[3..5].parse().unwrap();
            let n = idx % 5 + 1;
            expected_total += n;
            assert_eq!(parts, vec![n.to_string().as_str(), item.as_str()]);
        }
    }
    assert_eq!(
        wc_lines.next().unwrap().split_whitespace().collect::<Vec<_>>(),
        vec![expected_total.to_string().as_str(), "total"]
    );
    assert_eq!(wc_lines.next().unwrap(), "wc_rc=1");
    assert_eq!(wc_lines.next().unwrap(), "1");
    assert_eq!(wc_lines.next().unwrap(), "1");

    // 4. awk asort/asorti fast paths, multi-field print, tolower/toupper/substr/gensub direct output & pattern-only print.
    w.check(
        &[
            "-c",
            r#"
awk 'BEGIN {
    a["x"] = 10; a["y"] = 2; a["z"] = "100"; a["w"] = "abc"
    n = asort(a, b)
    for (i = 1; i <= n; i++) printf "%s%s", b[i], (i < n ? "," : "\n")
    printf "orig_x=%s\n", a["x"]
    m = asort(a, c, "@val_num_desc")
    for (i = 1; i <= m; i++) printf "%s%s", c[i], (i < m ? "," : "\n")
    k = asorti(a, d, "@ind_str_asc")
    for (i = 1; i <= k; i++) printf "%s%s", d[i], (i < k ? "," : "\n")
}'
printf 'a,b,c,d,e\nx,y\n\n' | awk -F, -v OFS='|' '{print $1, $4, $2}'
printf 'Hello_WORLD\nÄöÜ\n' | awk '{print tolower($0) "|" toupper($0)}'
printf 'abcdefghij\n你好世界xyz\n' | awk '{print substr($0, 2, 4) "|" substr($0, -3, 2) "|" substr($0, 2, 0)}'
printf 'req=123 req=456\naaa\n' | awk '{print gensub(/req=([0-9]+)/, "id=\\1(&)", 1) "|" gensub(/req=([0-9]+)/, "id=\\1", "g") "|" gensub(/(a|aa)/, "[\\1]", 1)}'
printf 'keep1\nskip\nkeep2\n' | awk -v ORS=';' '/keep/'
echo
"#,
        ],
        0,
        concat!(
            "2,10,100,abc\n",
            "orig_x=10\n",
            "100,10,2,abc\n",
            "w,x,y,z\n",
            "a|d|b\n",
            "x||y\n",
            "||\n",
            "hello_world|HELLO_WORLD\n",
            "äöü|ÄÖÜ\n",
            "bcde|ab|\n",
            "好世界x|你好|\n",
            "id=123(req=123) req=456|id=123 id=456|req=123 req=456\n",
            "aaa|aaa|[aa]a\n",
            "keep1;keep2;\n",
        ),
    );

    // 5. sed multi -e fixed-capture & chunked output batching (including -n + p, multi-group, unterminated EOF).
    w.write("sed1.txt", "req=100 usr=alice\nreq=200 usr=bob");
    w.write("sed2.txt", "req=300 usr=carol\n");
    w.check(
        &[
            "-c",
            r#"
sed -E -e 's/req=([0-9]+)/id=\1/' -e 's/usr=([a-z]+)/u:\1/' sed1.txt sed2.txt
printf 'ab12\nxx\ncd34' | sed -n -E -e 's/([a-z]+)([0-9]+)/\2-\1/p'
"#,
        ],
        0,
        concat!(
            "id=100 u:alice\n",
            "id=200 u:bob\n",
            "id=300 u:carol\n",
            "12-ab\n",
            "34-cd",
        ),
    );

    // 6. grep -C/-B/-A whole_ctx_skip across >300 KiB chunks (with carry!), adjacent matches, -- separators, -n, -E, and CRLF.
    let mut big = Vec::with_capacity(340 * 1024);
    big.extend_from_slice(b"line00001 HIT_START\n");
    for i in 2..=5000 {
        let line = match i {
            4200 => format!("line{:05} HIT_FAR\n", i),
            4202 => format!("line{:05} HIT_NEAR\n", i),
            4999 => format!("line{:05} HIT_TAIL\n", i),
            _ => format!("line{:05} filler_padding_text_0123456789abcdefghijklmnopqrstuvwxyz\n", i),
        };
        big.extend_from_slice(line.as_bytes());
    }
    fs::write(w.0.join("ctx_big.txt"), &big).unwrap();
    w.write("ctx_crlf.txt", "a1\r\na2\r\nMATCH\r\na4\r\na5\r\n");
    w.check(
        &[
            "-c",
            r#"
grep -n -C 1 HIT ctx_big.txt
echo "---"
grep -n -E -C 1 'HIT_(FAR|TAIL)' ctx_big.txt
echo "---"
grep -C 1 MATCH ctx_crlf.txt | tr -d '\r'
"#,
        ],
        0,
        concat!(
            "1:line00001 HIT_START\n",
            "2-line00002 filler_padding_text_0123456789abcdefghijklmnopqrstuvwxyz\n",
            "--\n",
            "4199-line04199 filler_padding_text_0123456789abcdefghijklmnopqrstuvwxyz\n",
            "4200:line04200 HIT_FAR\n",
            "4201-line04201 filler_padding_text_0123456789abcdefghijklmnopqrstuvwxyz\n",
            "4202:line04202 HIT_NEAR\n",
            "4203-line04203 filler_padding_text_0123456789abcdefghijklmnopqrstuvwxyz\n",
            "--\n",
            "4998-line04998 filler_padding_text_0123456789abcdefghijklmnopqrstuvwxyz\n",
            "4999:line04999 HIT_TAIL\n",
            "5000-line05000 filler_padding_text_0123456789abcdefghijklmnopqrstuvwxyz\n",
            "---\n",
            "4199-line04199 filler_padding_text_0123456789abcdefghijklmnopqrstuvwxyz\n",
            "4200:line04200 HIT_FAR\n",
            "4201-line04201 filler_padding_text_0123456789abcdefghijklmnopqrstuvwxyz\n",
            "--\n",
            "4998-line04998 filler_padding_text_0123456789abcdefghijklmnopqrstuvwxyz\n",
            "4999:line04999 HIT_TAIL\n",
            "5000-line05000 filler_padding_text_0123456789abcdefghijklmnopqrstuvwxyz\n",
            "---\n",
            "a2\n",
            "MATCH\n",
            "a4\n",
        ),
    );

    // 7. Shell param // + case fast paths, cached [[ == glob ]] & case, and assoc write/read guardrails.
    w.check(
        &[
            "-c",
            r#"
s='a_b_c_a'
echo "${s//_/-}|${s/_/-}|${s/#a/Z}|${s/%a/Z}|${s/#/PRE_}|${s/%/_SUF}"
echo "${s//a/[&]}"
shopt -s nocasematch
echo "${s//A/X}"
shopt -u nocasematch
t='abCd'; u='äÖ'
echo "${t^^}|${t^}|${t,,}|${t,}|${t~~}|${t~}|${u^^}|${u,,}"
v='Item_42_End'
[[ $v == *_[0-9]*_End ]] && echo G1
[[ $v == *_[0-9]*_end ]] || echo G2
shopt -s nocasematch
[[ $v == *_[0-9]*_end ]] && echo G3
[[ $v == 'item_42_end' ]] && echo G4
case $v in *_[0-9]*_end) echo C1;; esac
shopt -u nocasematch
case $v in 'Item_42_End') echo C2;; esac
declare -A m; sum=0
for ((i=1; i<=5; i++)); do m[k$i]=$i; ((sum += m[k$i])); done
m[k1]+=9
echo "sum=$sum k1=${m[k1]}"
declare -Ai mi; mi[x]='2+3'; echo "mi=${mi[x]}"
(declare -r -A ro=([a]=1); ro[a]=2) 2>/dev/null
echo "ro_rc=$?"
(set -u; declare -A umap=([a]=1); echo $((umap[missing])) 2>/dev/null; echo "SHOULD_NOT_PRINT") 2>/dev/null
echo "u_nonzero=$(($? != 0))"
"#,
        ],
        0,
        concat!(
            "a-b-c-a|a-b_c_a|Z_b_c_a|a_b_c_Z|PRE_a_b_c_a|a_b_c_a_SUF\n",
            "[a]_b_c_[a]\n",
            "X_b_c_X\n",
            "ABCD|AbCd|abcd|abCd|ABcD|AbCd|ÄÖ|äö\n",
            "G1\n",
            "G2\n",
            "G3\n",
            "G4\n",
            "C1\n",
            "C2\n",
            "sum=15 k1=19\n",
            "mi=5\n",
            "ro_rc=1\n",
            "u_nonzero=1\n",
        ),
    );

    // 8. jq JSON_ESC_LUT escapes, duplicate keys, object pooling on NDJSON, select+bin fast path & error propagation.
    w.write(
        "jq_in.jsonl",
        concat!(
            "{\"a\":1,\"a\":2,\"s\":\"q\\\"b\\\\n\\nt\\tr\\r\\u0000\\u001f\\u007f\"}\n",
            "{\"id\":1,\"status\":200}\n",
            "{\"id\":2,\"status\":500}\n",
        ),
    );
    w.check(
        &[
            "-c",
            r#"
jq -c 'select(.status == 500 or .a == 2)' jq_in.jsonl
printf '{"id":1,"x":10}\n{"id":2,"x":20}\n' | jq '.'
printf '42\n' | jq -c 'select(.status == 500)' 2>jq_err.txt
echo "jq_err_rc=$?"
grep -c 'Cannot index number' jq_err.txt
"#,
        ],
        0,
        concat!(
            "{\"a\":2,\"s\":\"q\\\"b\\\\n\\nt\\tr\\r\\u0000\\u001f\\u007f\"}\n",
            "{\"id\":2,\"status\":500}\n",
            "{\n  \"id\": 1,\n  \"x\": 10\n}\n",
            "{\n  \"id\": 2,\n  \"x\": 20\n}\n",
            "jq_err_rc=5\n",
            "1\n",
        ),
    );
}

#[test]
fn v113_compat_audit_fl01_fl22_regressions() {
    let w = Work::new();
    std::fs::create_dir_all(w.0.join("dir_arg")).unwrap();
    std::fs::create_dir_all(w.0.join("tree/real/leaf")).unwrap();
    w.write("a.txt", "a\n");
    w.write("b.txt", "b\n");
    w.write("na.txt", "A\nb");
    w.write("nb.txt", "C\n");
    w.write("c.awk", "C\n");

    // FL-01 (sed dir -> exit 4, missing -> exit 2), FL-08 (paste -s dir blank record),
    // FL-09 (sed multi-file unterminated emptied line), FL-12 (cut bare '-').
    w.check(
        &[
            "-c",
            r#"
sed -n '1p' dir_arg 2>/dev/null; echo "sed_dir_1p=$?"
sed 's/a/x/' dir_arg 2>/dev/null; echo "sed_dir_s=$?"
sed -n '1p' a.txt dir_arg b.txt 2>/dev/null; echo "sed_dir_mid=$?"
sed -n '1p' no_such_sed_file 2>/dev/null; echo "sed_miss=$?"
paste -s a.txt dir_arg b.txt 2>/dev/null; echo "paste_s_rc=$?"
sed -e 's/b//g' -e 's/q/r/g' na.txt nb.txt | od -An -tx1 | tr -s ' \n' ' ' | sed 's/^ //; s/ $//'
printf '\n'
printf 'one:two\n' | cut -c - 2>/dev/null; echo "cut_c=$?"
printf 'one:two\n' | cut -d : -f - 2>/dev/null; echo "cut_f=$?"
"#,
        ],
        0,
        concat!(
            "sed_dir_1p=4\n",
            "sed_dir_s=4\n",
            "a\n",
            "sed_dir_mid=4\n",
            "sed_miss=2\n",
            "a\n\nb\n",
            "paste_s_rc=1\n",
            "41 0a 0a 43 0a\n",
            "cut_c=1\n",
            "cut_f=1\n",
        ),
    );

    // FL-02 (xargs -P 2 flushes queued batches before failing on quote/-s error),
    // FL-03 (grep -P lazy+backref & grep -E -o leftmost-longest backref).
    w.check(
        &[
            "-c",
            r#"
printf 'a\n"b\n' | xargs -P 2 -L 1 printf '<%s>\n' 2>/dev/null; echo "xargs_q=$?"
printf 'aa\nbbbbbbbbbb\n' | xargs -P 2 -s 18 -n 1 printf '<%s>\n' 2>/dev/null; echo "xargs_s=$?"
printf 'zzz\n' | grep -P '(a+?)\1'; echo "grep_p_nm=$?"
printf 'aaaa\n' | grep -P -o '(a+?)\1'
printf 'aaaa\n' | grep -E -o '(a|aa)\1'
"#,
        ],
        0,
        concat!(
            "<a>\n",
            "xargs_q=1\n",
            "<aa>\n",
            "xargs_s=1\n",
            "grep_p_nm=1\n",
            "aa\naa\n",
            "aaaa\n",
        ),
    );

    // FL-04 (diff -i must not fold -I; diff -C 3 -I keeps change markers inside emitted hunk).
    w.write("di1", "foo\n");
    w.write("di2", "FOO\n");
    w.write("di3", "foo\nbar\n");
    w.write("di4", "FOO\nbar\n");
    w.write("dc1", "x\nIGN1\ny\n");
    w.write("dc2", "x\nIGN2\nY\n");
    w.check(
        &[
            "-c",
            r#"
diff -i -I '^FOO$' di3 di4 >/dev/null; echo "di_match=$?"
diff -C 3 -I '^IGN' dc1 dc2 | grep '^! '
"#,
        ],
        0,
        concat!(
            "di_match=0\n",
            "! IGN1\n",
            "! y\n",
            "! IGN2\n",
            "! Y\n",
        ),
    );

    // FL-05 (awk implicit stdin ignores later ARGV additions; missing file is fatal, skips END).
    w.check(
        &[
            "-c",
            r#"
printf 'I\n' | awk 'BEGIN{ARGC=2} NR==1{ARGV[2]="c.awk";ARGC=3} {print}'
printf 'I\n' | awk 'NR==1{ARGV[2]="c.awk";ARGC=3} {print}' -
awk 'BEGIN{print "B"} {print} END{print "E"}' no_such_awk_file a.txt 2>/dev/null; echo "awk_miss=$?"
"#,
        ],
        0,
        concat!(
            "I\n",
            "I\nC\n",
            "B\n",
            "awk_miss=2\n",
        ),
    );

    // FL-06 (jq nth(-1), any/all short-circuit, nested contains type mismatch -> false).
    w.check(
        &[
            "-c",
            r#"
jq -n '[1,2,3] | nth(-1)'
jq -n '[0] | any((true, 1/0))'
jq -n '[0] | all((false, 1/0))'
jq -n '{"a":"1"} | contains({"a":1})'
jq -n '1 | contains("x")' 2>/dev/null; echo "jq_top=$?"
"#,
        ],
        0,
        concat!(
            "3\n",
            "true\n",
            "false\n",
            "false\n",
            "jq_top=5\n",
        ),
    );

    // FL-07 (globstar non-existent prefix), FL-10 (sort -nu locale decimal/thousands),
    // FL-14 (mapfile into declare -ai), FL-16 (date DST gap + %::z/%:::z + negative sub-ns),
    // FL-17 (printf %, %c '', %.0f >2^53).
    w.check(
        &[
            "-c",
            r#"
shopt -s globstar nullglob
set -- tree/**/missing/**
echo "glob_n=$#"
printf '1,2 A\n1,15 B\n' | LC_ALL=de_DE.utf8 sort -nu
printf '1,500\n2\n' | LC_ALL=en_US.utf8 sort -n
declare -ai ma
mapfile -t ma <<< $'2+3\n4*2'
echo "ma=${ma[0]},${ma[1]}"
TZ=America/New_York date -d '2024-03-10 02:30:00 tomorrow' '+%F %T %z' 2>/dev/null; echo "dst_gap=$?"
TZ=America/New_York date -d '2024-03-10 01:30:00 tomorrow' '+%F %T %z'
TZ=UTC0 date -d '2000-01-02' '+%:z %::z %:::z'
TZ=UTC0 date -d '@-0.0000000009' '+%s %N'
printf '%' 2>/dev/null; echo "pf_pct=$?"
printf 'A%cB' '' | od -An -tx1 | tr -s ' \n' ' ' | sed 's/^ //; s/ $//'
printf '\n'
LC_ALL=C printf '%.0f\n' 9007199254740993
"#,
        ],
        0,
        concat!(
            "glob_n=0\n",
            "1,15 B\n1,2 A\n",
            "2\n1,500\n",
            "ma=5,8\n",
            "dst_gap=1\n",
            "2024-03-11 01:30:00 -0400\n",
            "+00:00 +00:00:00 +00\n",
            "-1 999999999\n",
            "pf_pct=1\n",
            "41 00 42\n",
            "9007199254740993\n",
        ),
    );

    // FL-13 (arith comma side effect + subscript syntax error in -c & file mode),
    // FL-18 (lastpipe ERR trap & set -e EXIT PIPESTATUS),
    // FL-19 (read -a / scalar declare -i error in -c & file mode + raw non-UTF-8 bytes).
    w.check(
        &[
            "-c",
            r#"
a=9; ((a=1,2 +)) 2>/dev/null; echo "comma=$?,$a"
a=9; (((a=1,2+))) 2>/dev/null; echo "pcomma=$?,$a"
(a=(9); if ((a[+]=2)); then echo Y; else echo N; fi; echo AFTER) 2>/dev/null; echo "sub_c=$?"
shopt -s lastpipe
trap 'printf "ERR %s [%s]\n" "$?" "${PIPESTATUS[*]}"' ERR
: | false
printf 'after1 %s [%s]\n' "$?" "${PIPESTATUS[*]}"
! : | false
printf 'after2 %s [%s]\n' "$?" "${PIPESTATUS[*]}"
trap - ERR
(declare -ai ra; if read -a ra <<< '2+'; then echo OK; else echo FAIL; fi; echo CONT) 2>/dev/null; echo "read_ai_c=$?"
printf 'a b\377c\n' | { IFS= read -r x; printf '%s' "$x"; } | od -An -tx1 | tr -s ' \n' ' ' | sed 's/^ //; s/ $//'
printf '\n'
printf 'a b\377c\n' | { read -a arr; printf '%s|%s' "${arr[0]}" "${arr[1]}"; } | od -An -tx1 | tr -s ' \n' ' ' | sed 's/^ //; s/ $//'
printf '\n'
"#,
        ],
        0,
        concat!(
            "comma=1,1\n",
            "pcomma=1,1\n",
            "sub_c=1\n",
            "ERR 1 [1]\n",
            "ERR 1 [0 1]\n",
            "after1 1 [0 1]\n",
            "ERR 1 [1]\n",
            "after2 0 [0 1]\n",
            "read_ai_c=1\n",
            "61 20 62 ff 63\n",
            "61 7c 62 ff 63\n",
        ),
    );
    w.write(
        "file_modes.sh",
        concat!(
            "a=(9)\n",
            "if ((a[+]=2)); then echo Y; else echo N; fi\n",
            "echo AFTER_SUB\n",
            "declare -ai ra\n",
            "if read -a ra <<< '2+'; then echo OK; else echo FAIL; fi\n",
            "echo AFTER_READ\n",
        ),
    );
    let out = w.check(&["file_modes.sh"], 0, "AFTER_SUB\nAFTER_READ\n");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!stderr.contains("((:"), "subscript error should not have ((: prefix: {stderr}");
    assert!(stderr.contains("read:"), "read int-array error should have read: prefix: {stderr}");

    // FL-20 (seq -f exact decimal, >2^53 ints including %f/%.2Lf, -w leading zeros),
    // FL-21 (split mode conflict, invalid counts, -n balanced remainder),
    // FL-22 (join -t '' whole-line & -e on empty key/field).
    w.write("j1", "a,1\n\nb,2\n");
    w.write("j2", "a,1\n\nb,2\n");
    w.write("j3", ",x\n");
    w.write("j4", ",y\n");
    w.check(
        &[
            "-c",
            r#"
seq -f '%.1f' 0 0.1 0.3
seq -f '%.0f' 9007199254740991 9007199254740995
seq -f '%.2Lf' 9007199254740992 9007199254740994
seq -f '[%f]' 18446744073709551614 18446744073709551615
seq -w 001 003
printf 'a\nb\n' | split -l 1 -b 1 - sp_ 2>/dev/null; echo "sp_conf=$?"
printf 'a\nb\n' | split -l wat - sp_ 2>/dev/null; echo "sp_bad=$?"
printf 'abcdefg' | split -n 3 - spn_ && printf '%s:%s:%s\n' "$(cat spn_aa)" "$(cat spn_ab)" "$(cat spn_ac)"
join -t '' j1 j2
join -t , -e EMPTY -o 0,1.2,2.2 j3 j4
"#,
        ],
        0,
        concat!(
            "0.0\n0.1\n0.2\n0.3\n",
            "9007199254740991\n9007199254740992\n9007199254740993\n9007199254740994\n9007199254740995\n",
            "9007199254740992.00\n9007199254740993.00\n9007199254740994.00\n",
            "[18446744073709551614.000000]\n[18446744073709551615.000000]\n",
            "001\n002\n003\n",
            "sp_conf=1\n",
            "sp_bad=1\n",
            "abc:de:fg\n",
            "a,1\n\nb,2\n",
            "EMPTY,x,y\n",
        ),
    );

    // FL-15 (find -L -maxdepth N symlink loop detection before print; find -H/-L root -xtype l/d).
    std::fs::create_dir_all(w.0.join("ftree/a")).unwrap();
    #[cfg(unix)]
    let link_ok = std::os::unix::fs::symlink(".", w.0.join("ftree/a/self")).is_ok()
        && std::os::unix::fs::symlink("ftree", w.0.join("flink")).is_ok();
    #[cfg(windows)]
    let link_ok = std::process::Command::new("cmd")
        .args(["/c", "mklink", "/J"])
        .arg(w.0.join("ftree/a/self"))
        .arg(w.0.join("ftree/a"))
        .output()
        .is_ok_and(|o| o.status.success())
        && std::process::Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .arg(w.0.join("flink"))
            .arg(w.0.join("ftree"))
            .output()
            .is_ok_and(|o| o.status.success());
    if link_ok {
        w.check(
            &[
                "-c",
                r#"
find -L ftree -maxdepth 2 -print 2>loop.err; echo "loop_rc=$?"
grep -c 'File system loop detected' loop.err
printf 'H-l=%s H-d=%s L-l=%s P-d=%s\n' \
  "$(find -H flink -maxdepth 0 -xtype l)" \
  "$(find -H flink -maxdepth 0 -xtype d)" \
  "$(find -L flink -maxdepth 0 -xtype l)" \
  "$(find -P flink -maxdepth 0 -xtype d)"
"#,
            ],
            0,
            concat!(
                "ftree\n",
                "ftree/a\n",
                "loop_rc=1\n",
                "1\n",
                "H-l=flink H-d= L-l=flink P-d=flink\n",
            ),
        );
        let _ = std::fs::remove_dir(w.0.join("ftree/a/self")).or_else(|_| std::fs::remove_file(w.0.join("ftree/a/self")));
        let _ = std::fs::remove_dir(w.0.join("flink")).or_else(|_| std::fs::remove_file(w.0.join("flink")));
    }
}

#[test]
fn v113_deep_compat_wave2_regressions() {
    let w = Work::new();

    // 1. date: -f batch mode (file, stdin, invalid continuation, NUL truncation, -f/-d conflict, @comma epoch).
    std::fs::write(w.0.join("dates_ok.txt"), b"@0\0ignored\nnot-a-date\n@1\n").unwrap();
    w.check(
        &[
            "-c",
            r#"
TZ=UTC0 date -f dates_ok.txt '+%s.%N' 2>/dev/null; echo "f_rc=$?"
printf '@0\n@2\n' | TZ=UTC0 date -f - '+%s'
TZ=UTC0 date -d @0 -f dates_ok.txt '+%s' 2>/dev/null; echo "conf_rc=$?"
TZ=UTC0 date -d '@12,03' '+%s|%3N'
TZ=UTC0 date -d '@-12,03' '+%s|%3N'
"#,
        ],
        0,
        concat!(
            "0.000000000\n",
            "1.000000000\n",
            "f_rc=1\n",
            "0\n2\n",
            "conf_rc=1\n",
            "12|030\n",
            "-13|970\n",
        ),
    );

    // 2. awk: redirected getline leaves NR/FNR intact; runtime ARGV/ARGC expansion after stdin fallback.
    std::fs::write(w.0.join("a.txt"), b"A1\nA2\n").unwrap();
    std::fs::write(w.0.join("c.txt"), b"C1\nC2\n").unwrap();
    w.check(
        &[
            "-c",
            r#"
awk '{if (NR==1) { getline x < "c.txt"; printf "G:%d:%d:%s\n", NR, FNR, x } printf "R:%d:%d:%s\n", NR, FNR, $0}' a.txt
printf 'I1\nI2\n' | awk '{if (NR==1) { ARGV[2]="c.txt"; if (ARGC<3) ARGC=3 } printf "%s:%d:%d:%s\n", FILENAME, FNR, NR, $0}'
printf 'I1\n' | awk 'BEGIN{ARGC=0} {if (NR==1) { ARGV[2]="c.txt"; ARGC=3 } printf "%s:%d:%s\n", FILENAME, NR, $0}' a.txt
printf 'I1\n' | awk 'BEGIN{delete ARGV[1]} {if (NR==1) { ARGV[2]="c.txt"; ARGC=3 } printf "%s:%d:%s\n", FILENAME, NR, $0}' a.txt
"#,
        ],
        0,
        concat!(
            "G:1:1:C1\n",
            "R:1:1:A1\n",
            "R:2:2:A2\n",
            "-:1:1:I1\n",
            "-:2:2:I2\n",
            "c.txt:1:3:C1\n",
            "c.txt:2:4:C2\n",
            "-:1:I1\n",
            "c.txt:2:C1\n",
            "c.txt:3:C2\n",
            "-:1:I1\n",
        ),
    );

    // 3. seq: -0.0 sign preservation (with and without -w) and inf bounds.
    w.check(
        &[
            "-c",
            r#"
seq -- -0.0 0.5 0.5
seq -w -- -0.0 0.5 1.0
seq -- inf 2; echo "inf_rc=$?"
"#,
        ],
        0,
        "-0.0\n0.5\n-0.0\n00.5\n01.0\ninf_rc=0\n",
    );

    // 4. join: multi-char -t, C vs UTF-8 multibyte -t, POSIX isblank, --header empty left,
    // --check-order abort before print, and GNU seen_unpairable disorder timing.
    std::fs::write(w.0.join("ju1"), "aé1\n".as_bytes()).unwrap();
    std::fs::write(w.0.join("ju2"), "aé2\n".as_bytes()).unwrap();
    std::fs::write(w.0.join("jws1"), b"a\x0bx 1\n").unwrap();
    std::fs::write(w.0.join("jws2"), b"a\x0bx 2\n").unwrap();
    std::fs::write(w.0.join("jempty"), b"").unwrap();
    std::fs::write(w.0.join("jhdr"), b"H2 B\na 2\n").unwrap();
    std::fs::write(w.0.join("jun1"), b"b B\na A\nc C\n").unwrap();
    std::fs::write(w.0.join("jun2"), b"b Y\nc Z\nd Q\n").unwrap();
    std::fs::write(w.0.join("jun3"), b"b B\na A\n0 0\n").unwrap();
    w.check(
        &[
            "-c",
            r#"
join -t '::' ju1 ju2 2>/dev/null; echo "mc_rc=$?"
LC_ALL=C join -t 'é' ju1 ju2 2>/dev/null; echo "c_mb_rc=$?"
LC_ALL=C.UTF-8 join -t 'é' ju1 ju2
join jws1 jws2
join --header jempty jhdr
join -t : jun1 jun2; echo "unp1_rc=$?"
join --check-order -t : jun1 jun2 2>/dev/null; echo "chk_rc=$?"
join -t : jun3 jun2 2>/dev/null; echo "unp2_rc=$?"
"#,
        ],
        0,
        concat!(
            "mc_rc=1\n",
            "c_mb_rc=1\n",
            "aé1é2\n",
            "a\x0bx 1 2\n",
            "H2 B\n",
            "unp1_rc=0\n",
            "chk_rc=1\n",
            "unp2_rc=1\n",
        ),
    );

    // 5. printf: %b width/precision before \c, %#.3g on -0, LC_ALL=C \uXXXX, de_DE comma float.
    w.check(
        &[
            "-c",
            r#"
printf '<%5.1b>X\n' 'ab\cdef'; echo "after1"
printf '<%-5.2b>X\n' 'abc\cdef'; echo "after2"
printf '%#.3g\n' -0
LC_ALL=C printf '%b\n' '\u00e9'
LC_ALL=de_DE.utf8 printf '%.2f\n' 1,25
LC_ALL=de_DE.utf8 printf '%.2f\n' 1.25 2>/dev/null; echo "dot_rc=$?"
"#,
        ],
        0,
        concat!(
            "<    aafter1\n",
            "<ab   after2\n",
            "-0.00\n",
            "\\u00E9\n",
            "1,25\n",
            "1,00\n",
            "dot_rc=1\n",
        ),
    );

    // 6. arith-flow: partial parenthesized LHS, ArithAbort vs CmdAbort under set -e / posix,
    // and IntArith (-c exits 1, file continues even under set -e / set -o posix).
    let file_script = w.0.join("arith_file.sh");
    std::fs::write(
        &file_script,
        concat!(
            "set -e\n",
            "a=9\n",
            "declare -i v=8; v='08+1-08'; echo \"should_skip1\"\n",
            "array=(z o); printf '%s\\n' \"${array[a[+]=2]}\"; echo \"should_skip2\"\n",
            "(( a[+]=2 )); echo \"should_skip3\"\n",
            "x='a[+]=2'; printf '%s\\n' \"$((x))\"; echo \"should_skip4\"\n",
            "printf '%s\\n' \"$((1+))\"; echo \"should_skip5\"\n",
            "echo \"file_ok:$a\"\n",
        ),
    )
    .unwrap();
    let posix_file = w.0.join("arith_posix.sh");
    std::fs::write(
        &posix_file,
        concat!(
            "set -o posix\n",
            "declare -i v=8; v='08+1-08'; echo \"skip\"\n",
            "echo \"after_int\"\n",
            "printf '%s\\n' \"$((1+))\"\n",
            "echo \"after_arith\"\n",
        ),
    )
    .unwrap();
    w.check(
        &[
            "-c",
            r#"
a=9; (( (a=1)+ )) 2>/dev/null; echo "lhs_a=$a"
bash -c $'set -e\nprintf "%s" "$((1+))" 2>/dev/null; echo "skip"\necho "e_arith_ok"' 2>/dev/null
bash -c $'set -e\ns=abc; printf "%s" "${s:0:-9}" 2>/dev/null; echo "skip"\necho "e_sub_ok"' 2>/dev/null
bash -c 'set -o posix; printf "%s" "$((1+))" 2>/dev/null; echo "no"' 2>/dev/null; echo "posix_c_rc=$?"
bash -c 'set -o posix; x="a[+]=2"; printf "%s" "$((x))" 2>/dev/null; echo "no"' 2>/dev/null; echo "sub_var_rc=$?"
bash -c 'set -e; readonly r=1; r=2 2>/dev/null; echo "no"' 2>/dev/null; echo "ro_e_rc=$?"
bash arith_file.sh 2>/dev/null
bash arith_posix.sh 2>/dev/null; echo "posix_f_rc=$?"
"#,
        ],
        0,
        concat!(
            "lhs_a=1\n",
            "e_arith_ok\n",
            "e_sub_ok\n",
            "posix_c_rc=127\n",
            "sub_var_rc=1\n",
            "ro_e_rc=1\n",
            "file_ok:9\n",
            "after_int\n",
            "posix_f_rc=1\n",
        ),
    );

    // 7. grep -P & -w: non-capturing, lookahead, ASCII \w/-w, alternation/lazy -w backtracking.
    w.check(
        &[
            "-c",
            r#"
printf 'aa\nab\n' | grep -P -e '(?:(a))\1'
printf 'aa\nab\n' | grep -P -e '(?=(a))\1'
printf 'a\nb\n' | grep -P -e '(?!a)b'
printf 'éé\nAA\n_aa\néaa\naaé\n' | LC_ALL=C.UTF-8 grep -P -e '(\w)\1'
printf 'éaa\naaé\n_aa\n' | LC_ALL=C.UTF-8 grep -P -w -e '(a|aa)\1'
printf 'aa aa\nab\n' | grep -P -w -e '(a|aa)'
printf 'aa aa\nab\n' | grep -P -w -e 'a+?'
printf 'aa aa\nab\n' | grep -E -w -e 'a|aa'
printf 'aa aa\nab\n' | grep -G -w -e 'a\|aa'
"#,
        ],
        0,
        concat!(
            "aa\n",
            "aa\n",
            "ab\n",
            "b\n",
            "AA\n_aa\néaa\naaé\n",
            "éaa\naaé\n",
            "aa aa\n",
            "aa aa\n",
            "aa aa\n",
            "aa aa\n",
        ),
    );
}

#[test]
fn v114_perf_and_compat_regressions() {
    use std::io::Write as _;
    use std::process::Stdio;
    let w = Work::new();

    // 1. Incremental line-by-line parsing, alias/unalias/BASH_ALIASES, and streaming -s stdin.
    let out_inc = Command::new(env!("CARGO_BIN_EXE_flash-sh"))
        .args(["-c", "echo line1\nif then"])
        .env_remove("FLASH_SH_APPLET")
        .current_dir(&w.0)
        .output()
        .unwrap();
    assert_eq!(out_inc.status.code(), Some(2));
    assert_eq!(String::from_utf8_lossy(&out_inc.stdout), "line1\n");

    let out_same = Command::new(env!("CARGO_BIN_EXE_flash-sh"))
        .args(["-c", "echo line1; if then"])
        .env_remove("FLASH_SH_APPLET")
        .current_dir(&w.0)
        .output()
        .unwrap();
    assert_eq!(out_same.status.code(), Some(2));
    assert_eq!(String::from_utf8_lossy(&out_same.stdout), "");

    w.check(
        &[
            "-c",
            r#"
shopt -s expand_aliases
alias greet='echo hello'
greet world
alias run='echo '
alias target='WORLD'
run target
alias echo='echo prefix'
echo hi
unalias echo
printf '%s\n' "${BASH_ALIASES[greet]}"
alias a='echo 1'
alias a
unalias a
alias a 2>/dev/null; echo "rc1=$?"
unalias -a
echo "cnt=${#BASH_ALIASES[@]}"
"#,
        ],
        0,
        concat!(
            "hello world\n",
            "WORLD\n",
            "prefix hi\n",
            "echo hello\n",
            "alias a='echo 1'\n",
            "rc1=1\n",
            "cnt=0\n",
        ),
    );

    let mut child = Command::new(env!("CARGO_BIN_EXE_flash-sh"))
        .arg("-s")
        .env_remove("FLASH_SH_APPLET")
        .current_dir(&w.0)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"if true; then\nread -r line\necho \"got:<$line>\"\nfi\npayload line\n")
        .unwrap();
    let out_s = child.wait_with_output().unwrap();
    assert_eq!(out_s.status.code(), Some(0));
    assert_eq!(String::from_utf8_lossy(&out_s.stdout), "got:<payload line>\n");

    let mut child2 = Command::new(env!("CARGO_BIN_EXE_flash-sh"))
        .arg("-s")
        .env_remove("FLASH_SH_APPLET")
        .current_dir(&w.0)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child2
        .stdin
        .take()
        .unwrap()
        .write_all(b"IFS= read -r x; printf '<%s>\\n' \"$x\"\nsecond line data\n")
        .unwrap();
    let out_s2 = child2.wait_with_output().unwrap();
    assert_eq!(out_s2.status.code(), Some(0));
    assert_eq!(String::from_utf8_lossy(&out_s2.stdout), "<second line data>\n");

    // 2. grep -P lookbehind (fixed & variable length), SIMD prefilter, and parallel -c (>4 MiB).
    w.check(
        &[
            "-c",
            r#"
printf 'foo123\nbar456\nbaz789\nbar12 bar34\n' | grep -Po '(?<=bar)[0-9]+'
printf 'foobar\nbazbar\nbar\n' | grep -Po '(?<!foo)bar'
printf 'a1\nbc2\nd3\n' | grep -Po '(?<=a|bc)[0-9]+'
printf 'ababab\n' | grep -Po '(?<=ab)a'
"#,
        ],
        0,
        "456\n12\n34\nbar\nbar\n1\n2\na\na\n",
    );
    let mut big_p = Vec::with_capacity(4_500_000);
    for i in 0..60_000 {
        let lvl = if i % 10 == 0 { "ERROR" } else { "INFO " };
        let svc = i % 12;
        let line = format!("2026-12-23T00:00:00Z {} svc-{:02} req={:07} padding_payload_abcdefghijkl\n", lvl, svc, i);
        big_p.extend_from_slice(line.as_bytes());
    }
    fs::write(w.0.join("big_pcre.log"), &big_p).unwrap();
    w.check(
        &[
            "-c",
            "grep -Pc 'ERROR(?=.*svc-06)' big_pcre.log; grep -Po '(?<=ERROR svc-06 req=)[0-9]+' big_pcre.log | wc -l",
        ],
        0,
        "1000\n1000\n",
    );

    // 3. awk PROCINFO["sorted_in"], 3-arg match reuse/reset, FPAT gawk empty-field parity, regex FS LUT, and for-in safety.
    w.check(
        &[
            "-c",
            r#"
awk 'BEGIN{
    a["c"]=1; a["a"]=3; a["b"]=2
    PROCINFO["sorted_in"]="@ind_str_asc"
    for(k in a) printf "%s=%d ", k, a[k]; print ""
    PROCINFO["sorted_in"]="@val_num_desc"
    for(k in a) printf "%s=%d ", k, a[k]; print ""
    PROCINFO["sorted_in"]="@ind_str_desc"
    for(k in a) { if(k=="b") delete a["a"]; printf "%s ", k }; print ""
}'
printf 'req=10\nno_match\nreq=25\n' | awk '{r=match($0, /req=([0-9]+)/, m); print r, RSTART, RLENGTH, m[0], m[1], m[1,"start"], m[1,"length"]}'
printf '"a, 1","b",3,"c"\na,,b\n,a,\n,\n"",a,"b,c"d,e\n' | awk 'BEGIN{FPAT="([^,]*)|(\"[^\"]+\")"} {printf "%d:", NF; for(i=1;i<=NF;i++) printf "<%s>", $i; print ""}'
printf '1,foo_bar,3,42.5,end\n,a__b,,99,\n' | awk -F'[,_]+' '{print NF, $1, $2, $4, $5}'
"#,
        ],
        0,
        concat!(
            "a=3 b=2 c=1 \n",
            "a=3 b=2 c=1 \n",
            "c b \n",
            "1 1 6 req=10 10 5 2\n",
            "0 0 -1    \n",
            "1 1 6 req=25 25 5 2\n",
            "4:<\"a, 1\"><\"b\"><3><\"c\">\n",
            "3:<a><><b>\n",
            "3:<><a><>\n",
            "2:<><>\n",
            "5:<\"\"><a><\"b,c\"><d><e>\n",
            "6 1 foo 3 42.5\n",
            "5  a 99 \n",
        ),
    );

    // 4. Shell CoW subshell, fused globstar, IFS=, read fast path (incl. IFS target), and fast applet cmdsub.
    fs::create_dir_all(w.0.join("gt/sub1/deep")).unwrap();
    fs::create_dir_all(w.0.join("gt/.hid")).unwrap();
    w.write("gt/top.txt", "1\n");
    w.write("gt/sub1/mid.txt", "2\n");
    w.write("gt/sub1/deep/bot.txt", "3\n");
    w.write("gt/.hid/secret.txt", "4\n");
    w.write("wc_in.txt", "l1\nl2\nl3\n");
    w.check(
        &[
            "-c",
            r#"
declare -A big=([k1]=v1 [k2]=v2)
( : )
( big[k1]=changed )
echo "${big[k1]}:${big[k2]}"
shopt -s globstar
g=(gt/**/*.txt)
printf '%s\n' "${g[@]}"
IFS=','
IFS=: read -r IFS b <<< "1:2"
echo "ifs=<$IFS> b=<$b>"
printf 'a,b,c,d,e\n1,2,3,,\n' | while IFS=, read -r x1 x2 x3 x4 x5; do echo "$x1|$x2|$x3|$x4|$x5"; done
n=$(wc -l < wc_in.txt)
echo "n=$n"
m=$(wc -l < no_such_file_v114 2>/dev/null); echo "mrc=$? m=<$m>"
"#,
        ],
        0,
        concat!(
            "v1:v2\n",
            "gt/sub1/deep/bot.txt\n",
            "gt/sub1/mid.txt\n",
            "gt/top.txt\n",
            "ifs=<,> b=<2>\n",
            "a|b|c|d|e\n",
            "1|2|3||\n",
            "n=3\n",
            "mrc=1 m=<>\n",
        ),
    );

    // 5. sed UTF-8 y///, SIMD range delete, l [WIDTH]; cmp EOF quotes; diff -x/-E/-Z/-p/-e/-y/-W; xargs -I; declare -a/-A='(...)'.
    w.write("y1.txt", "测试数据");
    w.write("y2.txt", "测试\n");
    w.write("d_in.txt", "1\n2\n3\n4\n5");
    w.write("cmp_a", "abc");
    w.write("cmp_b", "abcd");
    fs::create_dir_all(w.0.join("dx1")).unwrap();
    fs::create_dir_all(w.0.join("dx2")).unwrap();
    w.write("dx1/keep.txt", "1\n");
    w.write("dx1/skip.log", "1\n");
    w.write("dx2/keep.txt", "1\n");
    w.write("dx2/skip.log", "2\n");
    w.write("de1", "a\nb\nc\n");
    w.write("de2", "a\nB\nc\nd\n");
    w.write("dy1", "a\nb\n");
    w.write("dy2", "a\nc\n");
    w.write("dz1", "hello   \n");
    w.write("dz2", "hello\n");
    w.write("dtab1", "a\tb\n");
    w.write("dtab2", "a       b\n");
    w.write("dp1", "int foo() {\n  a;\n  b;\n  c;\n  d;\n  e;\n}\n");
    w.write("dp2", "int foo() {\n  a;\n  b;\n  c;\n  d;\n  E;\n}\n");
    w.check(
        &[
            "-c",
            r#"
sed 'y/测试数据/甲乙丙丁/' y1.txt y2.txt
sed '2,3d' d_in.txt; echo
printf 'a\tb\007c\n' | sed -n 'l 10'
printf '12345678901234567890\n' | sed -n 'l 10'
LC_ALL=C cmp cmp_a cmp_b 2>&1; echo "cmprc=$?"
LC_ALL=C.UTF-8 cmp cmp_a cmp_b 2>&1; echo "cmprc2=$?"
diff -r -x '*.log' dx1 dx2; echo "dxrc=$?"
diff -e de1 de2; echo "derc=$?"
diff -y -W 20 dy1 dy2; echo "dyrc=$?"
diff -Z dz1 dz2; echo "dzrc=$?"
diff -E dtab1 dtab2; echo "dErc=$?"
diff -up dp1 dp2 | grep '^@@'
printf '  a b  \n' | xargs -I{} echo '<{}>'
declare -a ca='(1 2 3)'
declare -A cm='([x]=1 [y]="a b")'
echo "${#ca[@]}:${ca[1]}|${#cm[@]}:${cm[x]}:${cm[y]}"
"#,
        ],
        0,
        concat!(
            "甲乙丙丁\n甲乙\n",
            "1\n4\n5\n",
            "a\\tb\\ac$\n",
            "123456789\\\n012345678\\\n90$\n",
            "cmp: EOF on 'cmp_a' after byte 3, in line 1\ncmprc=1\n",
            "cmp: EOF on \u{2018}cmp_a\u{2019} after byte 3, in line 1\ncmprc2=1\n",
            "dxrc=0\n",
            "3a\nd\n.\n2c\nB\n.\nderc=1\n",
            "a\ta\nb     |\tc\ndyrc=1\n",
            "dzrc=0\n",
            "dErc=0\n",
            "@@ -3,5 +3,5 @@ int foo() {\n",
            "<a b  >\n",
            "3:2|2:1:a b\n",
        ),
    );
}

#[test]
fn v115_perf_and_compat_regressions() {
    let w = Work::new();

    // 1. awk: regex RS (per-stream cursor, IGNORECASE, getline isolation), FIELDWIDTHS (ASCII/skip/*/UTF-8),
    //    split() char-class LUT ([...] vs [...]+), multi-dim subscript, IGNORECASE comparisons,
    //    positional printf %n$, switch/case/fallthrough/regex, and indirect @fn() calls.
    w.write("rs_a.txt", "x--y--z");
    w.write("rs_b.txt", "1--2--3");
    w.write("gl.txt", "alpha,10\nbeta,20\ngamma,30\n");
    w.check(
        &[
            "-c",
            r#"
printf 'a12b345c' | awk -v RS='[0-9]+' '{printf "<%s:%s>", $0, RT}'; echo
printf 'aSEP1bsep2c' | awk -v IGNORECASE=1 -v RS='sep[0-9]' '{printf "<%s:%s>", $0, RT}'; echo
awk -v RS='--' '{getline g < "rs_b.txt"; printf "[%s|%s]", $0, g} END{print ""}' rs_a.txt
awk 'BEGIN{while((getline line < "gl.txt")>0){n++; last=line} print n, last}'
printf 'abcdef123456\n' | awk -v FIELDWIDTHS='2 4 *' '{print $1,$2,$3}'
printf 'XXabYY1234\n' | awk -v FIELDWIDTHS='2:2 2:4' '{print $1,$2}'
printf '中文测试ab12\n' | awk -v FIELDWIDTHS='2 2 *' '{print $1,$2,$3}'
printf 'a,,b_c\n' | awk '{n=split($0,a,/[,_]/); printf "%d:%s|%s|%s|%s\n", n, a[1], a[2], a[3], a[4]}'
printf 'a,,b__c\n' | awk '{n=split($0,a,/[,_]+/); printf "%d:%s|%s|%s\n", n, a[1], a[2], a[3]}'
printf 'a,,b_c\n' | awk -F'[,_]' '{print NF, $1, $2, $3, $4}'
printf 'k1,g1,5\nk1,g1,7\nk2,g2,3\n' | awk -F, '{a[$1,$2]+=$3; c[$1,$2]++} END{print a["k1","g1"], c["k1","g1"], (("k2","g2") in a); delete a["k2","g2"]; print (("k2","g2") in a)}'
awk 'BEGIN{IGNORECASE=1; print ("a"=="A"), ("b">"A"), ("A"<"b"), ("a"!="A")}'
printf 'Hello\n' | awk 'BEGIN{IGNORECASE=1} {print ($1=="hello"), ("HELLO"==$1)}'
awk 'BEGIN{printf "%2$s=%1$d|%2$*1$s|\n", 4, "x"}'
awk 'BEGIN{
  for (i=1; i<=3; i++) {
    switch(i) {
      case 1: printf "one,"; break
      case 2: printf "two,"; break
      default: printf "other,"
    }
  }
  x="ab"
  switch(x) {
    case /a/: printf "R"
    case "z": printf "F"; break
    default: printf "D"
  }
  print ""
}'
awk 'function dbl(x){return x*2} BEGIN{fn="dbl"; t["op"]="dbl"; b="toupper"; print @fn(21), @t["op"](5), @b("hi")}'
awk 'BEGIN{print strftime("%Y-%m-%d %H:%M:%S", 0, 1)}'
"#,
        ],
        0,
        concat!(
            "<a:12><b:345><c:>\n",
            "<a:SEP1><b:sep2><c:>\n",
            "[x|1][y|2][z|3]\n",
            "3 gamma,30\n",
            "ab cdef 123456\n",
            "ab 1234\n",
            "中文 测试 ab12\n",
            "4:a||b|c\n",
            "3:a|b|c\n",
            "4 a  b c\n",
            "12 2 1\n0\n",
            "1 1 1 0\n",
            "1 1\n",
            "x=4|   x|\n",
            "one,two,other,RF\n",
            "42 10 HI\n",
            "1970-01-01 00:00:00\n",
        ),
    );

    // 2. Shell indexed/positional array slicing fast path & negative length error.
    w.check(
        &[
            "-c",
            r#"
a=(a b c d e)
echo "${a[@]: -3:2}|${a[@]:1:2}|${a[@]:2:0}|${#a[@]}"
( echo "${a[@]:1:-1}" ) 2>err1.txt; echo "rc1=$?"
grep -c 'substring expression < 0' err1.txt
set -- x y z w
echo "${@:2:2}"
( echo "${@:2:-1}" ) 2>err2.txt; echo "rc2=$?"
grep -c 'substring expression < 0' err2.txt
"#,
        ],
        0,
        concat!(
            "c d|b c||5\n",
            "rc1=1\n",
            "1\n",
            "y z\n",
            "rc2=1\n",
            "1\n",
        ),
    );

    // 3. wc -L (SWAR ASCII + tabs + UTF-8), shuf (zero-copy file + sparse -i -n).
    w.write("shuf_in.txt", "one\ntwo\nthree\nfour\nfive\n");
    w.check(
        &[
            "-c",
            r#"
printf 'abcd\n\ta\n中文12\n1234567890\n' | wc -lwcLm | awk '{print $1,$2,$3,$4,$5}'
shuf shuf_in.txt | sort | tr '\n' ','
echo
shuf -i 1-1000000 -n 50 | sort -nu | wc -l
"#,
        ],
        0,
        concat!(
            "4 4 24 28 10\n",
            "five,four,one,three,two,\n",
            "50\n",
        ),
    );

    // 4. grep -P \K, \Q...\E, \xHH/\x{HHHH}, -f -, and backref greedy/lazy.
    w.write("gf.txt", "foo\nbar\nbaz\n");
    w.check(
        &[
            "-c",
            r#"
printf 'key=val123 key=abc\n' | grep -Po 'key=\K[a-z0-9]+'
printf 'a:1 b:2\n' | grep -Po '(?<=a:)\K[0-9]+'
printf 'a.bA\n' | grep -P '\Qa.b\E\x41'
printf 'helloABworld\n' | grep -Po '\x{41}\x42'
printf 'a.b=123\n' | grep -Po '\Qa.b=\E\K[0-9]+'
printf 'bar\n' | grep -f - gf.txt
printf 'ab1ab2ab\n' | grep -Po '([a-z]{2}).*\1'
printf 'ab1ab2ab\n' | grep -Po '([a-z]{2}).*?\1'
"#,
        ],
        0,
        concat!(
            "val123\nabc\n",
            "1\n",
            "a.bA\n",
            "AB\n",
            "123\n",
            "bar\n",
            "ab1ab2ab\n",
            "ab1ab\n",
        ),
    );

    // 5. find -printf %T TZ support, env -C pwd, diff --suppress-common-lines / -F, cp --parents, jq -R/--slurpfile/--rawfile.
    fs::create_dir_all(w.0.join("ec")).unwrap();
    fs::create_dir_all(w.0.join("src/x/y")).unwrap();
    fs::create_dir_all(w.0.join("dst")).unwrap();
    w.write("src/x/y/f", "hi\n");
    w.write("dy1", "a\nb\nc\n");
    w.write("dy2", "a\nB\nc\n");
    w.write("df1", "def f():\n a\n b\n c\n d\n e\n");
    w.write("df2", "def f():\n a\n b\n c\n d\n E\n");
    w.write("sf.json", "1\n2\n");
    w.write("rf.txt", "hi\n");
    w.check(
        &[
            "-c",
            r#"
touch -d '2025-01-02 03:04:05 UTC' ft.txt
TZ=UTC find ft.txt -printf '%TY-%Tm-%Td %TH:%TM\n'
TZ=UTC-8 find ft.txt -printf '%TY-%Tm-%Td %TH:%TM\n'
env -C ec pwd | xargs basename
diff -y --suppress-common-lines -W 20 dy1 dy2; echo "dyrc=$?"
diff -u -F '^def' df1 df2 | grep '^@@'
cp --parents src/x/y/f dst && cat dst/src/x/y/f
printf 'a\nb\n' | jq -Rc '.'
printf 'a\nb\n' | jq -Rsc 'split("\n")'
jq -cn --slurpfile x sf.json '$x'
jq -cn --rawfile x rf.txt '$x'
echo '{"val":5,"cat":"ok"}' | jq -c '.val += 1 | .extra = .cat'
"#,
        ],
        0,
        concat!(
            "2025-01-02 03:04\n",
            "2025-01-02 11:04\n",
            "ec\n",
            "b     |\tB\ndyrc=1\n",
            "@@ -3,4 +3,4 @@ def f():\n",
            "hi\n",
            "\"a\"\n\"b\"\n",
            "[\"a\",\"b\",\"\"]\n",
            "[1,2]\n",
            "\"hi\\n\"\n",
            "{\"val\":6,\"cat\":\"ok\",\"extra\":\"ok\"}\n",
        ),
    );

    // 6. Round 2 shell compat: type / command -v / -V with aliases (expand_aliases on & off),
    // and declare -A mixed subscript/unsubscripted error vs valid kv pairs.
    w.check(
        &[
            "-c",
            r#"
alias ll='echo hi'
alias sq="echo 'it'"
type -t ll 2>/dev/null; echo "off_t=$?"
command -v ll 2>/dev/null; echo "off_v=$?"
shopt -s expand_aliases
type ll
type -t ll
type -p ll; echo "p_rc=$?"
command -v ll
command -v sq
command -V ll
alias echo='printf %s'
type -a echo | head -n 2
unalias echo
declare -A kv=(k1 v1 k2 v2)
echo "kv=${kv[k1]}:${kv[k2]}"
declare -A okm=(a 1 [k]=2)
echo "okm=${okm[a]}:${#okm[@]}"
declare -A bad=([k]=1 x) 2>assoc_err1.txt; echo "b1=$?"
grep -c 'must use subscript when assigning associative array' assoc_err1.txt
echo "b1k=${!bad[*]}:${bad[k]}"
declare -A bad2=([k]= x) 2>assoc_err2.txt; echo "b2=$?"
grep -c 'must use subscript when assigning associative array' assoc_err2.txt
arr_b=({1..5})
echo "br1=${#arr_b[@]}:${arr_b[*]}"
arr_b2=(x{a,b}y [10]={1..2})
echo "br2=${#arr_b2[@]}:${arr_b2[0]}:${arr_b2[1]}:${arr_b2[10]}"
(set +B; arr_nb=({1..3}); echo "nbr=${#arr_nb[@]}:${arr_nb[0]}")
declare -A assoc_nb=({a,b} {1,2})
echo "anb=${#assoc_nb[@]}:${assoc_nb[{a,b}]}"
"#,
        ],
        0,
        concat!(
            "off_t=1\n",
            "off_v=1\n",
            "ll is aliased to `echo hi'\n",
            "alias\n",
            "p_rc=0\n",
            "alias ll='echo hi'\n",
            "alias sq='echo '\\''it'\\'''\n",
            "ll is aliased to `echo hi'\n",
            "echo is aliased to `printf %s'\n",
            "echo is a shell builtin\n",
            "kv=v1:v2\n",
            "okm=1:2\n",
            "b1=1\n",
            "1\n",
            "b1k=k:1\n",
            "b2=1\n",
            "1\n",
            "br1=5:1 2 3 4 5\n",
            "br2=3:xay:xby:{1..2}\n",
            "nbr=1:{1..3}\n",
            "anb=1:{1,2}\n",
        ),
    );

    // 7. Round 2 awk: patsplit (LUT/regex/seps/UTF-8/empty/aliased), 4-arg split (single-byte/LUT/regex),
    // getline ERRNO, paragraph mode RS="" (main & getline), and print $0 > literal file.
    w.write("para.txt", "\n\nalpha\nbeta\n\n\ngamma\n\ndelta");
    w.check(
        &[
            "-c",
            r#"
printf 'a,10,中,30\n,x,\n\n' | awk '{
  n = patsplit($0, a, /[^,]+/, s)
  out = n ":"
  for (i=1; i<=n; i++) out = out a[i] "|"
  out = out "S:"
  for (i=0; i<=n; i++) if (i in s) out = out i "=" s[i] ";"
  print out
}'
printf 'k1=10;k2=20\n' | awk '{
  n = patsplit($0, a, /[a-z0-9]+/)
  print n, a[1], a[2], a[3], a[4]
}'
printf 'a,b,c\n' | awk '{
  n = split($0, a, /,/, s)
  print n, a[1], a[2], a[3], length(s), s[1], s[2]
}'
printf 'a,;b;;c\n' | awk '{
  n = split($0, a, /[,;]+/, s)
  print n, a[1], a[2], a[3], s[1], s[2]
}'
awk 'BEGIN { r = (getline x < "no_such_awk_file_r2"); print r, (ERRNO != "") }'
awk 'BEGIN { RS="" } { gsub(/\n/, "/"); print NR, $0, length(RT) }' para.txt
awk 'BEGIN { RS=""; while ((getline r < "para.txt") > 0) { gsub(/\n/, "/", r); n++; print n, r, length(RT) } }'
printf 'line1\nline2\n' | awk '{ print $0 > "awk_r2.out" }'
cat awk_r2.out
"#,
        ],
        0,
        concat!(
            "4:a|10|中|30|S:0=;1=,;2=,;3=,;4=;\n",
            "1:x|S:0=,;1=,;\n",
            "0:S:\n",
            "4 k1 10 k2 20\n",
            "3 a b c 2 , ,\n",
            "3 a b c ,; ;;\n",
            "-1 1\n",
            "1 alpha/beta 3\n",
            "2 gamma 2\n",
            "3 delta 0\n",
            "1 alpha/beta 3\n",
            "2 gamma 2\n",
            "3 delta 0\n",
            "line1\nline2\n",
        ),
    );

    // 8. Round 2 grep -P \K (fixed-lit DFA, regex-prefix capture, lookbehind whole_only_mode),
    // diff --left-column & parallel diff -rq, uniq -w/-s ASCII & UTF-8, sed \U/\L/\u/\l/\E fast path.
    w.write(
        "glog.txt",
        "ts=1 latency=42 ok\nts=2 latency=7 latency=99\nno match here\nts=3 LATENCY=55\n",
    );
    w.write("lc1.txt", "same1\nold\nsame2\n");
    w.write("lc2.txt", "same1\nnew\nsame2\n");
    w.write("uq.txt", "prefix_001_a\nprefix_001_b\nprefix_002_a\nää1\nää2\n");
    fs::create_dir_all(w.0.join("dt1/sub")).unwrap();
    fs::create_dir_all(w.0.join("dt2/sub")).unwrap();
    for i in 0..24 {
        let name = format!("f{:02}.txt", i);
        let body = format!("same-{}\n", i);
        w.write(&format!("dt1/{}", name), &body);
        w.write(
            &format!("dt2/{}", name),
            if i == 5 || i == 19 { "changed\n" } else { &body },
        );
    }
    w.write("dt1/sub/z.txt", "only1\n");
    w.write("dt2/sub/z.txt", "only2\n");
    w.check(
        &[
            "-c",
            r#"
grep -Po 'latency=\K[0-9]+' glog.txt | tr '\n' ','
echo
grep -Pbo 'latency=\K[0-9]+' glog.txt | tr '\n' ','
echo
grep -Poi 'latency=\K[0-9]+' glog.txt | tr '\n' ','
echo
grep -Po '[a-z]+=\K[0-9]+' glog.txt | tr '\n' ','
echo
grep -Po '(?<=latency=)[0-9]+' glog.txt | tr '\n' ','
echo
printf 'ab\n' | grep -Po 'a\K'; echo "ek=$?"
diff -y --left-column -W 20 lc1.txt lc2.txt; echo "lcrc=$?"
diff -rq dt1 dt2 | tr '\n' '|'
echo
uniq -w 10 uq.txt | tr '\n' ','
echo
uniq -s 7 -w 3 uq.txt | tr '\n' ','
echo
printf 'cat_12 dog_34 café\n' | sed -E 's/(cat_[0-9]+)/\U\1\E/'
printf 'hello WORLD\n' | sed -E -e 's/([a-z]+)/\u\1/' -e 's/(WORLD)/\L\1\E/'
printf 'café\n' | sed -E 's/(café)/\U\1\E/'
"#,
        ],
        0,
        concat!(
            "42,7,99,\n",
            "13:42,32:7,42:99,\n",
            "42,7,99,55,\n",
            "1,42,2,7,99,3,\n",
            "42,7,99,\n",
            "ek=0\n",
            "same1 (\nold   |\tnew\nsame2 (\nlcrc=1\n",
            "Files dt1/f05.txt and dt2/f05.txt differ|Files dt1/f19.txt and dt2/f19.txt differ|Files dt1/sub/z.txt and dt2/sub/z.txt differ|\n",
            "prefix_001_a,prefix_002_a,ää1,ää2,\n",
            "prefix_001_a,prefix_002_a,ää1,\n",
            "CAT_12 dog_34 café\n",
            "Hello world\n",
            "CAFÉ\n",
        ),
    );

    // 9. Round 3: inline read <<< / << (zero-syscall + small-pipe + large-pipe >64KiB),
    // cat -n/-b/-s/-E/-A SWAR fast paths, awk typeof/gensub/gsub LUT/sorted_in,
    // sed \xHH replacement & 2-capture delim fast path, grep -r --include/--exclude.
    fs::create_dir_all(w.0.join("gr/skip")).unwrap();
    fs::create_dir_all(w.0.join("gr/keep")).unwrap();
    for i in 0..20 {
        w.write(
            &format!("gr/keep/k{:02}.txt", i),
            if i == 7 || i == 14 { "hello NEEDLE world\n" } else { "no match here\n" },
        );
    }
    w.write("gr/keep/ignored.log", "NEEDLE in log\n");
    w.write("gr/skip/s.txt", "NEEDLE in skip\n");
    w.check(
        &[
            "-c",
            r#"
IFS=: read -r a b <<< "key:42"
echo "hs1=$a|$b"
read -a arr <<< "one two three"
echo "hs2=${#arr[@]}:${arr[1]}"
read -n 3 ch <<< "abcdef"
echo "hs3=$ch"
read x <<< 'a\ b'
echo "hs4=$x"
read -r hd <<EOF
hello heredoc
second line
EOF
echo "hd=$hd"
{ read r1; read r2; } <<< $'line1\nline2'
echo "grp=$r1|$r2"
big=$(printf '%070000d' 0)
read -r bvar <<< "$big"
echo "biglen=${#bvar}"
printf 'abcdefgh12345678\t\x01\x7f\r\n\n\nend\n' | cat -A
printf 'a\n\n\nb\n' | cat -nsE
printf '42 hello\n' | awk '{a[1]=1; x=5; s="hi"; print typeof(a), typeof(x), typeof(s), typeof(u), typeof($1), typeof($2)}'
printf 'row_1,cat_05,123\n' | awk '{s=gensub(/cat_([0-9]+)/, "C\\1", "g", $0); print s}'
printf 'a1_b2 c3_d4\n' | awk '{s=gensub(/([a-z])([0-9])/, "\\2\\1", "g"); print s}'
printf 'abc123def456\n' | awk '{n=gsub(/[0-9]+/, "N"); print n, $0}'
printf 'a,中,b\n' | awk '{n=gsub(/[^,]+/, "X"); print n, $0}'
awk 'BEGIN{PROCINFO["sorted_in"]="@ind_str_desc"; a["b"]=1; a["a"]=2; a["c"]=3; for(k in a) o=o k; print o}'
awk 'BEGIN{PROCINFO["sorted_in"]="@ind_num_asc"; a["10"]=1; a["2"]=2; a["1"]=3; for(k in a) o=o k ","; print o}'
printf 'A\n' | sed 's/\x41/\x42\x43/'
printf 'row_12,cat_34,val_56\n' | sed -E 's/([a-z]+)_([0-9]+)/\2:\1/g'
printf 'row_12,cat_34\n' | sed -E 's/([a-z]+)_([0-9]+)/\U\2:\1\E/'
printf 'ab12 cd34\n' | sed -E 's/([a-z]+)([0-9]+)/\2-\1/g'
grep -r --include='*.txt' --exclude-dir=skip 'NEEDLE' gr | sort
"#,
        ],
        0,
        concat!(
            "hs1=key|42\n",
            "hs2=3:two\n",
            "hs3=abc\n",
            "hs4=a b\n",
            "hd=hello heredoc\n",
            "grp=line1|line2\n",
            "biglen=70000\n",
            "abcdefgh12345678^I^A^?^M$\n$\n$\nend$\n",
            "     1\ta$\n     2\t$\n     3\tb$\n",
            "array number string untyped strnum string\n",
            "row_1,C05,123\n",
            "1a_2b 3c_4d\n",
            "2 abcNdefN\n",
            "3 X,X,X\n",
            "cba\n",
            "1,2,10,\n",
            "BC\n",
            "12:row,34:cat,56:val\n",
            "12:ROW,cat_34\n",
            "12-ab 34-cd\n",
            "gr/keep/k07.txt:hello NEEDLE world\n",
            "gr/keep/k14.txt:hello NEEDLE world\n",
        ),
    );

    // 10. Round 4: arith fast eval & ArithFor single-body fast path, [[ =~ ]] fixed_cap1/cap_locs,
    // printf -v zero-alloc fast path, direct plain-brace expansion, awk concat/dense/asort, jq sort_by/group_by(.field).
    w.write(
        "jq_r4.jsonl",
        "{\"id\":3,\"cat\":\"b\",\"s\":\"hi\\\"x\"}\n{\"id\":1,\"cat\":\"a\",\"s\":\"ok\"}\n{\"id\":2,\"cat\":\"b\",\"s\":\"z\"}\n{\"id\":4,\"s\":\"noncat\"}\n",
    );
    w.check(
        &[
            "-c",
            r#"
s=0; for ((i=1;i<=100;i++)); do (( s += i * 3 - (i % 7) )); done; echo "af=$s"
x=10; echo "ar=$((x++))/$x/$((++x))/$((x+=5))/$((x-=2))/$((x*2))/$((x/3))/$((x%4))"
readonly ro=7
( (( ro++ )) ) 2>/dev/null; echo "rorc=$?"
( (( 1 / 0 )) ) 2>/dev/null; echo "dzrc=$?"
n=0; for ((i=0;i<5;i++)); do t="req_${i}_ok"; [[ $t =~ req_([0-9]+)_ ]] && n=$((n+${BASH_REMATCH[1]})); done; echo "rm1=$n:${BASH_REMATCH[0]}:${BASH_REMATCH[1]}"
[[ "ab_99" =~ ([a-z]+)_([0-9]+) ]] && echo "rm2=${BASH_REMATCH[0]}|${BASH_REMATCH[1]}|${BASH_REMATCH[2]}"
[[ "nope" =~ req_([0-9]+)_ ]]; echo "rm3=$?:${#BASH_REMATCH[@]}"
for ((i=0;i<3;i++)); do printf -v pv "%04d:%s" "$i" ok; done; echo "pv=$pv"
declare -i pvi=0; printf -v pvi "%d" 42; echo "pvi=$pvi"
( printf -v ro "%d" 1 ) 2>/dev/null; echo "pvro=$?"
b1=({1..5}); b2=({01..03}); b3=(p{a,b}s); b4=({5..1..2}); b5=({,x})
echo "br=${b1[*]}|${b2[*]}|${b3[*]}|${b4[*]}|${#b5[@]}:${b5[0]}"
awk 'BEGIN{for(i=1;i<=5;i++){a[i]="k"((i*3)%5); m["k"((i*3)%5)]=i}; n=asort(a); print n,a[1],a[n],m["k3"],m["k0"]}'
awk 'BEGIN{a[1]="z"; a[2]=2; a[3]=10; a[4]="a"; n=asort(a); print a[1],a[2],a[3],a[4]}'
jq -sc 'sort_by(.id) | map(.id)' jq_r4.jsonl
jq -sc 'group_by(.cat) | map(length)' jq_r4.jsonl
jq -sc 'unique_by(.cat) | map(.cat)' jq_r4.jsonl
jq -sc 'group_by(.s) | map(.[0].s)' jq_r4.jsonl
jq -sc '.[0].s' jq_r4.jsonl
"#,
        ],
        0,
        concat!(
            "af=14853\n",
            "ar=10/11/12/17/15/30/5/3\n",
            "rorc=1\n",
            "dzrc=1\n",
            "rm1=10:req_4_:4\n",
            "rm2=ab_99|ab|99\n",
            "rm3=1:0\n",
            "pv=0002:ok\n",
            "pvi=42\n",
            "pvro=1\n",
            "br=1 2 3 4 5|01 02 03|pas pbs|5 3 1|1:x\n",
            "5 k0 k4 1 5\n",
            "2 10 a z\n",
            "[1,2,3,4]\n",
            "[1,1,2]\n",
            "[null,\"a\",\"b\"]\n",
            "[\"hi\\\"x\",\"noncat\",\"ok\",\"z\"]\n",
            "\"hi\\\"x\"\n",
        ),
    );

    // 11. Round 5: awk fixed_cap2 match & pure/single-return user calls, jq -S/--sort-keys &
    // to_entries/from_entries/with_entries, arith assoc/array subscript fast eval,
    // shell function POS_POOL & FUNCNEST, zero-alloc ${x##*/}/${y%.*}, cached ${x//glob/rep}, SIMD mapfile.
    w.write("mf_r5.txt", "line1\nline2\nline3\nlast");
    w.check(
        &[
            "-c",
            r#"
printf 'cat_12,val_345\nno_match\ncat_7,val_89\n' | awk '{if(match($0, /cat_([0-9]+),val_([0-9]+)/, m)) print m[0]"|"m[1]"|"m[2]"|"m[1,"start"]"|"m[2,"length"]; else print "MISS|"length(m)}'
printf 'a_1_b\n' | awk '{if(match($0, /([a-z]+)_([0-9]+)_([a-z]+)/, m)) print m[1],m[2],m[3]}'
awk 'function f(x){return x*3-1} function g(a, b){b[1]=a+10; return b[1]} BEGIN{s=0; for(i=1;i<=5;i++) s+=f(i); r=g(5, arr); print s, r, arr[1]}'
printf '{"b":1,"a":{"z":9,"m":2},"c":[1,{"y":3,"x":4}]}\n' | jq -Sc '.'
printf '{"b":1,"a":2}\n' | jq -c 'to_entries | from_entries'
printf '{"a":1,"b":2}\n' | jq -c 'with_entries(.value += 10)'
declare -A am; am[k0]=10; am[k1]=25; s=0; for ((i=0;i<2;i++)); do (( s += am["k$i"] )); done; echo "am=$s"
ia=(3 7 11); s2=0; for ((i=0;i<3;i++)); do (( s2 += ia[i] )); done; echo "ia=$s2"
fs=0; f() { local x=$1; (( fs += x )); }; for ((i=1;i<=5;i++)); do f "$i"; done; echo "fn=$fs"
( FUNCNEST=3; rec() { rec; }; rec ) 2>/dev/null; echo "fnrc=$?"
p="a/b/c/file.tar.gz"; y=${p##*/}; z=${y%.*}; echo "st=$y|$z"
g="foo_123_bar_456_baz"; echo "gs=${g//_[0-9]*_/X}|${g/_[0-9]*_/X}"
mapfile -t mf < mf_r5.txt; echo "mf=${#mf[@]}:${mf[0]}:${mf[3]}"
mapfile -t -s 1 mf2 < mf_r5.txt; echo "mf2=${#mf2[@]}:${mf2[0]}"
"#,
        ],
        0,
        concat!(
            "cat_12,val_345|12|345|5|3\n",
            "MISS|0\n",
            "cat_7,val_89|7|89|5|2\n",
            "a 1 b\n",
            "40 15 15\n",
            "{\"a\":{\"m\":2,\"z\":9},\"b\":1,\"c\":[1,{\"x\":4,\"y\":3}]}\n",
            "{\"b\":1,\"a\":2}\n",
            "{\"a\":11,\"b\":12}\n",
            "am=35\n",
            "ia=21\n",
            "fn=15\n",
            "fnrc=1\n",
            "st=file.tar.gz|file.tar\n",
            "gs=fooXbaz|fooXbaz\n",
            "mf=4:line1:last\n",
            "mf2=3:line2\n",
        ),
    );
}

#[test]
fn v116_perf_and_compat_regressions() {
    let w = Work::new();
    w.check(
        &[
            "-c",
            r#"
# 1. Negative zero-padded brace sequence expansion (sh_brace_neg_pad)
echo "bp=$(echo {-03..2} {02..-02})"
# 2. In-place string append (plain, readonly, declare -i, declare -u / persistent)
s=""; for ((i=0;i<200;i++)); do s+="ab"; done; echo "sa=${#s}:${s:0:4}"
declare -u su="a"; su+="bc"; echo "su=$su"
su2="old"; declare -u su2; su2+="a"; echo "su2=$su2"
declare -i si=10; si+=5; echo "si=$si"
readonly sro="x"; ( sro+="y" ) 2>/dev/null; echo "sro=$?"
# 3. Register-VM ArithFor: normal, 0-iter unset preservation, status=1 on 0 body, div-by-0 error
tot=0; for ((i=1;i<=100;i++)); do (( tot += i * 3 - (i % 7) )); done; echo "rf1=$tot:$?"
unset untouched; for ((i=10;i<5;i++)); do (( untouched += 1 )); done; echo "rf2=${untouched-UNSET}:$?"
for ((i=0;i<3;i++)); do (( i < 2 )); done; echo "rf3=$?"
( for ((i=2;i>=0;i--)); do (( x = 10 / i )); done ) 2>/dev/null; echo "rf4=$?"
# 4. Zero-alloc [ ] / test / [[ ]] integer & unary checks
c1=0; c2=0; for ((i=0;i<20;i++)); do [ "$i" -ge 10 ] && ((c1++)); [[ $i -lt 5 ]] && ((c2++)); done
echo "tc=$c1:$c2"
z=""; nz="ok"; [ -z "$z" ] && [ -n "$nz" ] && echo "tu=ok"
# 5. sed ASCII class+ LUT (positive, negated, global, non-global, UTF-8)
printf 'a123b456\nhello\nc9d\n' | sed -E 's/[0-9]+/N/g'
printf 'a123b456\n' | sed -E 's/[0-9]+/N/'
printf 'aa,bb,cc\n' | sed -E 's/[^,]+/X/g'
# 6. awk SIMD FS=" " & count_nf & in-place s=sprintf / s=gensub
printf '  a\t b   c \nno_spaces_here\n\n' | awk '{s+=NF} END{print "nf="s}'
printf '  a\t b   c \nno_spaces_here\n' | awk '{print NF ":" $1 "|" $2 "|" $3}'
printf 'cat_1,42\ncat_2,7\n' | awk -F, '{s=sprintf("%s_%04d",$1,$2+0); g=gensub(/cat_([0-9]+)/,"C\\1",1,$1); print s "|" g}'
"#,
        ],
        0,
        concat!(
            "bp=-03 -02 -01 000 001 002 002 001 000 -01 -02\n",
            "sa=400:abab\n",
            "su=ABC\n",
            "su2=OLDA\n",
            "si=15\n",
            "sro=1\n",
            "rf1=14853:0\n",
            "rf2=UNSET:0\n",
            "rf3=1\n",
            "rf4=1\n",
            "tc=10:5\n",
            "tu=ok\n",
            "aNbN\n",
            "hello\n",
            "cNd\n",
            "aNb456\n",
            "X,X,X\n",
            "nf=4\n",
            "3:a|b|c\n",
            "1:no_spaces_here||\n",
            "cat_1_0042|C1\n",
            "cat_2_0007|C2\n",
        ),
    );
}

#[test]
fn v116_r2_perf_and_compat_regressions() {
    let w = Work::new();
    w.check(
        &[
            "-c",
            r#"
# 1. grep -w literal, grep -i / -iw ASCII literal, UTF-8 fallback, grep -F -f multi
printf 'foo\nfoo_bar\nfoo-bar\n_foo\n1foo\nFOO\n' > gw.txt
printf 'gw1=%s\n' "$(grep -wc foo gw.txt)"
printf 'gw2=%s\n' "$(grep -iwc foo gw.txt)"
printf 'gi1=%s\n' "$(grep -ic foo gw.txt)"
printf 'foo\nbar\nbaz\nqux\n' > gff.txt
printf 'bar\nqux\n' > gpats.txt
printf 'gff=%s\n' "$(grep -F -f gpats.txt -c gff.txt)"
printf 'α\nK\nk\n' > guni.txt
printf 'guni=%s\n' "$(grep -ic k guni.txt)"
# 2. awk lazy $0 rebuild (OFS timing!), in-place sub/gsub on $k & var, compound a[$1]+=$3
printf 'a b c\n' | awk 'BEGIN{OFS=","} {$1="X"; OFS=":"; print $0}'
printf 'cat_1,10,5\ncat_2,20,7\ncat_1,30,3\n' | awk -F, '{n+=gsub(/cat_/,"C",$1); a[$1]+=$2; c[$1]++} END{print n, a["C1"], a["C2"], c["C1"]}'
printf 'a b c\n' | awk '{sub(/b/,"B",$2); print $0 "|" length() "|" $2}'
printf 'hello_world\n' | awk '{x=$1; n=gsub(/_/,"-",x); print n "|" x}'
# 3. sed multi -e chained chunk pipeline (fixed-cap + literal + ASCII class+)
printf 'cat_12,val_3,TAG_99\nno_match\ncat_7,val_8,TAG_1\n' | sed -E -e 's/cat_([0-9]+)/C\1/' -e 's/TAG_([0-9]+)/T\1/'
printf 'a12b34\nc56\n' | sed -E -e 's/[0-9]+/N/' -e 's/b/B/g'
# 4. Zero-alloc ${s//pat/rep} assign (all/first/prefix/suffix/& fallback) & zero-alloc case
s="foo_bar_baz"; t=${s//_/-}; u=${s/_/-}; v=${s/#foo/F}; z=${s/%baz/Z}; amp=${s/bar/[&]}
echo "sub=$t|$u|$v|$z|$amp"
c=0; for ((i=0;i<50;i++)); do case $i in *0|*5) ((c++));; *) ;; esac; done
x="hello_world"; case $x in foo*) r=1;; *lo_wo*) r=2;; *) r=3;; esac
y="abc"; case $y in a*) y="zzz"; r2="A";;& a*) r2+="B";; z*) r2+="Z";; esac
echo "case=$c:$r:$r2"
"#,
        ],
        0,
        concat!(
            "gw1=2\n",
            "gw2=3\n",
            "gi1=6\n",
            "gff=2\n",
            "guni=2\n",
            "X,b,c\n",
            "3 40 20 2\n",
            "a B c|5|B\n",
            "1|hello-world\n",
            "C12,val_3,T99\n",
            "no_match\n",
            "C7,val_8,T1\n",
            "aNB34\n",
            "cN\n",
            "sub=foo-bar-baz|foo-bar_baz|F_bar_baz|foo_bar_Z|foo_[bar]_baz\n",
            "case=10:2:AB\n",
        ),
    );
}

#[test]
fn v116_r3_perf_and_compat_regressions() {
    let w = Work::new();
    w.check(
        &[
            "-c",
            r#"
# 1. sed regex-free PREFIX([class]+)SUFFIX capture (single & multi -e, overlapping prefix, suffix check)
printf 'cat_cat_123,TAG_9\nid=42;id=7,\n' | sed -E 's/cat_([0-9]+)/C\1/'
printf 'cat_12,TAG_99\ncat_cat_5,TAG_0\n' | sed -E -e 's/cat_([0-9]+)/C\1/' -e 's/TAG_([0-9]+)/T\1/'
printf 'id=42;id=7,\n' | sed -E 's/id=([0-9]+),/[\1]/g'
printf 'a=foo,b=bar\n' | sed -E 's/a=([^,]+),/A:\1|/g'
# 2. jq direct projection, select(and/or/not) | {id, cat}, in-place update chain, errors & dup keys
printf '{"id":1,"cat":"c1","val":600,"ok":true}\n{"id":2,"cat":"c2","val":100,"ok":true}\n{"id":3,"cat":"c3","val":900,"ok":false}\n' > j3.jsonl
jq -r '.id' j3.jsonl | tr '\n' ','; echo
jq -c 'select(.ok and .val > 500) | {id, cat}' j3.jsonl
jq -c 'select((.ok | not) or .val < 200) | {id}' j3.jsonl | tr '\n' '|' ; echo
jq -c '.val += 1 | .cat = "x"' j3.jsonl | head -n 1
printf '{"a":1}\n' | jq -c '{x: .a, x: 9}'
printf '123\n' | jq '.id' 2>/dev/null; echo "jerr=$?"
printf '{"v":"str"}\n' | jq -c '.v += 1' 2>/dev/null; echo "juerr=$?"
# 3. sort -V multi-component VerRec edge cases & sort -t, -k1,1 -k3,3n (>70k parallel key extraction)
printf 'pkg-1.2.10\npkg-1.2.3\npkg-1.02.3\npkg-1.2.3~rc1\npkg-1.2.tar\n.dot\n..\n' | sort -V | tr '\n' '|' ; echo
printf 'b pkg-1.10.0\na pkg-1.2.0\na pkg-1.10.0\n' | sort -k2,2V | tr '\n' '|' ; echo
awk 'BEGIN{for(i=70000;i>=1;i--) printf "k%02d,x,%d\n", i%5, (i*17)%1000}' | sort -t, -k1,1 -k3,3n | awk 'NR==1{a=$0} NR==70000{b=$0} END{print a "|" b}'
# 4. awk single-pass printf + rollback on dynamic %*d
awk 'BEGIN{printf "%s:%04d|%*d\n", "ok", 7, 4, 9}'
"#,
        ],
        0,
        concat!(
            "cat_C123,TAG_9\n",
            "id=42;id=7,\n",
            "C12,T99\n",
            "cat_C5,T0\n",
            "id=42;[7]\n",
            "A:foo|b=bar\n",
            "1,2,3,\n",
            "{\"id\":1,\"cat\":\"c1\"}\n",
            "{\"id\":2}|{\"id\":3}|\n",
            "{\"id\":1,\"cat\":\"x\",\"val\":601,\"ok\":true}\n",
            "{\"x\":9}\n",
            "jerr=5\n",
            "juerr=5\n",
            "..|.dot|pkg-1.2.tar|pkg-1.2.3~rc1|pkg-1.02.3|pkg-1.2.3|pkg-1.2.10|\n",
            "a pkg-1.2.0|a pkg-1.10.0|b pkg-1.10.0|\n",
            "k00,x,0|k04,x,998\n",
            "ok:0007|   9\n",
        ),
    );
}

#[test]
fn v116_r4_perf_and_compat_regressions() {
    let w = Work::new();
    w.check(
        &[
            "-c",
            r#"
# 1. Zero-parse param arithmetic, assoc in-place update, small-arg func call & error edges
add() { (( s += $1 )); }
s=0; for ((i=1;i<=100;i++)); do add $i; done; echo "fn=$s"
( add ) 2>/dev/null; echo "fn_empty=$?"
add "1+2" && echo "fn_expr=$s"
declare -A m
for ((i=0;i<200;i++)); do k="k$((i%7))"; m[$k]=$(( ${m[$k]:-0} + 1 )); done
echo "assoc=${m[k0]}:${m[k6]}"
declare -A m2=([a]="" [b]="10")
echo "def=$(( ${m2[a]:-5} + 1 )):$(( ${m2[b]:-5} * 2 )):$(( ${m2[missing]:-9} - 4 ))"
readonly ro_v=1; ( (( ro_v += $s )) ) 2>/dev/null; echo "ro=$?"
( x=1; (( x /= 0 )) ) 2>/dev/null; echo "div0=$?"
# 2. jq fused map(select(...) | .v) | add + non-numeric fallback + standalone map
printf '[{"v":10},{"v":60},{"v":80},{"v":20}]\n' | jq -c 'map(select(.v > 50) | .v) | add'
printf '[{"v":10},{"v":60},{"v":80}]\n' | jq -c 'map(select(.v > 50) | .v)'
printf '[{"s":"a"},{"s":"b"}]\n' | jq -c 'map(.s) | add'
printf '[]\n' | jq -c 'map(select(.v > 0) | .v) | add'
# 3. diff aligned-line intern_lines (insertions, deletions, identical middle)
printf 'a\nb\nc\nd\ne\nf\n' > da.txt
printf 'a\nX\nb\nc\nd\nY\nf\n' > db.txt
diff -u da.txt db.txt | grep -E '^(@@|[-+][^-+])' | tr '\n' '|'; echo
# 4. join batched output + default blank + -t delim + multi-match + -e empty
printf 'a 1 2\nb 3\nb 4\nc 5\n' > j1.txt
printf 'a x\nb y\nd z\n' > j2.txt
join j1.txt j2.txt | tr '\n' '|'; echo
printf 'a,1,2\nb,3,4\n' > jc1.txt
printf 'a,x\nb,y\n' > jc2.txt
join -t, jc1.txt jc2.txt | tr '\n' '|'; echo
"#,
        ],
        0,
        concat!(
            "fn=5050\n",
            "fn_empty=1\n",
            "fn_expr=5053\n",
            "assoc=29:28\n",
            "def=6:20:5\n",
            "ro=1\n",
            "div0=1\n",
            "140\n",
            "[60,80]\n",
            "\"ab\"\n",
            "null\n",
            "@@ -1,6 +1,7 @@|+X|-e|+Y|\n",
            "a 1 2 x|b 3 y|b 4 y|\n",
            "a,1,2,x|b,3,4,y|\n",
        ),
    );
}

#[test]
fn v116_r5_perf_and_compat_regressions() {
    let w = Work::new();
    w.check(
        &[
            "-c",
            r#"
# 1. In-memory $(echo/printf | tr) & pipeline fusion + safety boundaries
x=$(echo hello | tr a-z A-Z); echo "cmdsub_tr=$x"
y=$(printf 'aaabbb123\n' | tr -s 'a-z'); echo "cmdsub_tr_s=$y"
z=$(printf 'a1b2c3\n' | tr -d '0-9'); echo "cmdsub_tr_d=$z"
leak=orig; w=$(printf -v leak hacked | tr a-z A-Z); echo "leak=$leak:$w"
bad=$(echo hi | tr -Z 2>/dev/null); echo "bad_tr=$?:$bad"
echo "hello world" | tr a-z A-Z
echo "alpha" | grep -q ph; echo "pipe_grep=$?:${PIPESTATUS[*]}"
# 2. Lazy local frames, pipestatus_zero invalidation, eval local, and single-stmt Brace func
x=top
g() { echo "g=$x"; x=mut; }
f() { local x=mid; g; echo "f=$x"; }
f; echo "top=$x"
ev() { eval "local z=99"; echo "ev=$z"; }
z=out; ev; echo "z=$z"
s=0; add() { (( s += $1 )); }
for ((i=1;i<=50;i++)); do add $i; done; echo "add=$s"
ret7() { return 7; }; ret7; echo "ret=$?:${PIPESTATUS[*]}"
false; echo "ps_fail=${PIPESTATUS[*]}"
PIPESTATUS=(9 8); echo "ps_user=${PIPESTATUS[*]}"
unset PIPESTATUS; true; echo "ps_after_unset=${PIPESTATUS[*]}"
# 3. awk AwkPrefixClassCap (gensub + sub/gsub), looks_numeric fast int, eval_num length
printf 'ID-001 x ID-099\n' | awk '{ print gensub(/ID-([0-9]+)/, "N:\\1", "g"), "|", gensub(/ID-([0-9]+)/, "N:\\1", 2) }'
printf 'aaa12 x12z x34y\n' | awk '{ print gensub(/aa([0-9]+)/, "[\\1]", "g"), "|", gensub(/x([0-9]+)y/, "<\\1>", "g") }'
printf 'id-42\n' | awk 'BEGIN{IGNORECASE=1} { print gensub(/ID-([0-9]+)/, "K:\\1", "g") }'
printf 'ID-7 ID-8\n' | awk '{ n = gsub(/ID-[0-9]+/, "[&]"); print n, $0 }'
printf 'user1,123,-45,2026-01-05,12345678901234567890\n' | awk '{ n=split($0,a,","); print n, (a[2]+0), (a[3]+0), (a[4]==2026), (a[5]==a[5]) }'
printf 'ABC\n' | awk '{ print length(tolower($0)), length(toupper($0)) }'
# 4. jq inline JObj (0, 1, 4, 5, 36 keys), duplicate keys, del, and NDJSON Rc<JObj> recycling
printf '{}\n{"a":1,"b":2,"a":3}\n{"a":1,"b":2,"c":3,"d":4}\n{"a":1,"b":2,"c":3,"d":4,"e":5}\n' | jq -c '.b |= empty' | tr '\n' '|'; echo
printf '{"id":1,"k":"a","v":10,"ok":true}\n{"id":2,"k":"b","v":20,"ok":false}\n' | jq -c '.v += 5 | .k = "x" | .z = 99' | tr '\n' '|'; echo
awk 'BEGIN{printf "{"; for(i=1;i<=36;i++){printf "%s\"k%d\":%d",(i>1?",":""),i,i}; print "}"}' | jq -c '.k1 + .k36'
"#,
        ],
        0,
        concat!(
            "cmdsub_tr=HELLO\n",
            "cmdsub_tr_s=ab123\n",
            "cmdsub_tr_d=abc\n",
            "leak=orig:\n",
            "bad_tr=1:\n",
            "HELLO WORLD\n",
            "pipe_grep=0:0 0\n",
            "g=mid\n",
            "f=mut\n",
            "top=top\n",
            "ev=99\n",
            "z=out\n",
            "add=1275\n",
            "ret=7:7\n",
            "ps_fail=1\n",
            "ps_user=0\n",
            "ps_after_unset=0\n",
            "N:001 x N:099 | ID-001 x N:099\n",
            "a[12] x12z x34y | aaa12 x12z <34>\n",
            "K:42\n",
            "2 [ID-7] [ID-8]\n",
            "5 123 -45 0 1\n",
            "3 3\n",
            "{}|{\"a\":3}|{\"a\":1,\"c\":3,\"d\":4}|{\"a\":1,\"c\":3,\"d\":4,\"e\":5}|\n",
            "{\"id\":1,\"k\":\"x\",\"v\":15,\"ok\":true,\"z\":99}|{\"id\":2,\"k\":\"x\",\"v\":25,\"ok\":false,\"z\":99}|\n",
            "37\n",
        ),
    );
}

#[test]
fn v116_r6_perf_and_compat_regressions() {
    let w = Work::new();
    w.write("c1.txt", "hello\n");
    w.write("c2.txt", "world\n");
    w.check(
        &[
            "-c",
            r#"
# 1. $(cat file...) fast path & error fallback
echo "cat1=$(cat c1.txt)"
echo "cat2=$(cat c1.txt c2.txt | tr '\n' '+')"
badc=$(cat no_such_file_r11 2>/dev/null); echo "cat_err=$?:$badc"
# 2. In-memory $(echo/printf | wc/cut/base64/sed/awk) & bounded grep
echo "wc1=$(printf 'a\nb\nc\n' | wc -l)"
echo "wc3=[$(printf 'a b\nc\n' | wc)]"
echo "cut=$(echo 'a,b,c,d' | cut -d, -f2,4)"
echo "cutc=$(echo 'abcdef' | cut -c2-4)"
b64=$(printf 'Hello!' | base64)
echo "b64=$b64:$(printf '%s' "$b64" | base64 -d)"
echo "b64w=$(printf 'abcdef' | base64 -w 4 | tr '\n' '|')"
badb=$(printf '!!!' | base64 -d 2>/dev/null); echo "b64_err=$?:$badb"
echo "sed1=$(echo 'foo-123-bar' | sed 's/[0-9][0-9]*/NUM/')"
echo "sed2=$(printf '1\n2\n3\n' | sed '1!G;h;$!d' | tr '\n' ',')"
echo "awk1=$(echo '10 20 30' | awk '{print $1+$3}')"
echo "awk2=$(echo 'a,5,b' | awk -F, -v k=7 '{print $1 ":" ($2+k)}')"
echo "awkenv=$(FOO_R11=ok awk 'BEGIN{print ENVIRON["FOO_R11"]}')"
echo "grep1=$(printf 'a\nfoo1\nb\nfoo2\n' | grep foo | tr '\n' '|')"
gnm=$(printf 'a\nb\n' | grep zzz); echo "grep_nm=$?:$gnm"
# 3. awk incremental field_spans (out-of-order, empty fields, FS change mid-record, $0 mutation) & PrintfFmt cache
printf '  alpha\t beta   42  gamma  \n' | awk '{ s = sprintf("%s:%05d:%s:%s", $3, $3, $1, $2); print s, "<"$9">" }'
printf 'a,,b,\n\n' | awk -F, '{ print NR ":" NF ":" "<"$4"><"$2"><"$1"><"$3"><"$5">" }'
printf 'x y,z\n' | awk '{ a=$2; FS=","; b=$2; $0=$0; c=$2; print a "|" b "|" c }'
printf 'a b c\n' | awk '{ x=$3; $0="p q r"; print x ":" $1 ":" $3 }'
awk 'BEGIN { print sprintf("%.2f|%%|%*d", 3.5, 4, 9) }'
# 4. Compound::For pre-compiled single-((...)) body (including status=1 on 0)
a=(10 20 30 0)
s=0
for x in "${a[@]}"; do (( s += x )); done
echo "for_sum=$s st=$? ps=${PIPESTATUS[*]}"
for x in 1 0; do (( x )); done
echo "for_zero=$? ps=${PIPESTATUS[*]}"
"#,
        ],
        0,
        concat!(
            "cat1=hello\n",
            "cat2=hello+world+\n",
            "cat_err=1:\n",
            "wc1=3\n",
            "wc3=[      2       3       6]\n",
            "cut=b,d\n",
            "cutc=bcd\n",
            "b64=SGVsbG8h:Hello!\n",
            "b64w=YWJj|ZGVm|\n",
            "b64_err=1:\n",
            "sed1=foo-NUM-bar\n",
            "sed2=3,2,1,\n",
            "awk1=40\n",
            "awk2=a:12\n",
            "awkenv=ok\n",
            "grep1=foo1|foo2|\n",
            "grep_nm=1:\n",
            "42:00042:alpha:beta <>\n",
            "1:4:<><><a><b><>\n",
            "2:0:<><><><><>\n",
            "y,z|y,z|z\n",
            "c:p:r\n",
            "3.50|%|   9\n",
            "for_sum=60 st=0 ps=0\n",
            "for_zero=1 ps=1\n",
        ),
    );
}

#[test]
fn v116_r7_perf_and_compat_regressions() {
    let w = Work::new();
    w.check(
        &[
            "-c",
            r#"
# 1. jq in-memory + CmdCache path_first fallback + error/exit-status/ENV/arg boundaries
x=$(echo '{"a":1,"b":"hello"}' | jq -r .b); echo "jq_r=$x"
echo '{"k":10}' | jq -e '.k > 20' >/dev/null; echo "jq_e=$?"
badj=$(echo '{bad' | jq . 2>/dev/null); echo "jq_bad=$?:$badj"
echo "jq_arg=$(echo '{}' | jq -r --arg v ok '$v')"
echo "jq_env=$(FOO_R12=yes jq -rn '$ENV.FOO_R12')"
# 2. Multi-stage (3..=5 stages) in-memory chains in $(...) and top-level + PIPESTATUS
echo "c3=$(echo '  foo,bar,baz  ' | tr -d ' ' | cut -d, -f2)"
echo "c5=$(printf 'a\nfoo1\nb\nfoo2\nfoo3\n' | grep foo | sed 's/foo/F/' | tail -n 2 | head -n 1)"
printf '1\n2\n3\n' | grep zzz | wc -l; echo "ps3=${PIPESTATUS[*]}"
echo "ht=$(printf '1\n2\n3\n4\n5\n' | tail -n +2 | head -n 2 | tr '\n' ',')"
echo "hc=$(printf 'abcdef' | head -c 3):$(printf 'abcdef' | tail -c 2)"
echo "gflags=$(printf 'Cat\ndog\nCAT\n' | grep -ic cat):$(printf 'a\nb\nc\n' | grep -Ev 'a|c')"
# 3. ParamOp::Length in zero-parse arithmetic + pre/suf ${x//pat/rep} in-place assign
s='alpha-123-beta'; y=${s//-/+}_; z="pre_${s//-/+}_suf"
n=0; (( n += ${#y} )); echo "sub=$y|$z|len=$n"
u8='你好a'; m=0; (( m += ${#u8} )); echo "u8=$m"
unset un_v; k=5; (( k += ${#un_v} )); echo "unset_len=$k"
( set -u; unset un_v2; (( k += ${#un_v2} )) ) 2>/dev/null; echo "nounset_rc=$?"
"#,
        ],
        0,
        concat!(
            "jq_r=hello\n",
            "jq_e=1\n",
            "jq_bad=5:\n",
            "jq_arg=ok\n",
            "jq_env=yes\n",
            "c3=bar\n",
            "c5=F2\n",
            "0\n",
            "ps3=0 1 0\n",
            "ht=2,3,\n",
            "hc=abc:ef\n",
            "gflags=2:b\n",
            "sub=alpha+123+beta_|pre_alpha+123+beta_suf|len=15\n",
            "u8=3\n",
            "unset_len=5\n",
            "nounset_rc=1\n",
        ),
    );
}

#[test]
fn issues_13_15_16_regressions() {
    let w = Work::new();
    w.check(
        &[
            "-c",
            r#"
# Issue #15: command substitution preserves arbitrary non-UTF-8 raw bytes across all fast & pipe paths
printf '\272\317\262\242\n' > raw.bin
w1=$(printf '\272\317')
w2=$(echo -n $'\272\317')
w3=$(cat raw.bin)
w4=$(< raw.bin)
w5=$(printf '\272\317\262\242\n' | tr '\272' 'X')
v=$(printf '\345\220\210')
echo "i15_1=$(printf '%s' "$w1" | od -An -tx1 | tr -s ' ')"
echo "i15_2=$(printf '%s' "$w2" | od -An -tx1 | tr -s ' ')"
echo "i15_3=$(printf '%s' "$w3" | od -An -tx1 | tr -s ' ')"
echo "i15_4=$(printf '%s' "$w4" | od -An -tx1 | tr -s ' ')"
echo "i15_5=$(printf '%s' "$w5" | od -An -tx1 | tr -s ' ')"
echo "i15_u=$(printf '%s' "$v" | od -An -tx1 | tr -s ' ')"

# Issue #16: built-in grep raw-byte patterns match consistently across CLI, -F, -E, -P, -f file, -f -, and backrefs
printf '\272\317\n' > pat.bin
printf '\272\317\nNOPE\n' > pats2.bin
printf '\377\376a\000b\000\n' > u16.bin
echo "g_bre=$(printf '\272\317\262\242\n' | grep -c $'\272\317'):$?"
echo "g_fix=$(printf '\272\317\262\242\n' | grep -Fc $'\272\317'):$?"
echo "g_txt=$(printf '\272\317\262\242\n' | grep -ac $'\272\317'):$?"
echo "g_igb=$(printf '\272\317\262\242\n' | grep -Ic $'\272\317'):$?"
echo "g_ics=$(printf 'AbC\272\317\n' | grep -Fic $'abc\272\317'):$?"
echo "g_ere=$(printf '\272\317\262\242\n' | grep -Ec $'\272.+\242'):$?"
echo "g_cls=$(printf 'x\272\317y\n' | grep -Eo $'[\272\317]+' | od -An -tx1 | tr -s ' ')"
echo "g_pcr=$(printf '\272\317\262\242\n' | grep -Pc $'\272\317'):$?"
echo "g_bkr=$(printf '\272\272\n' | grep -Ec $'(\272)''\1'):$?"
echo "g_f1=$(printf '\272\317\262\242\n' | grep -c -f pat.bin):$?"
echo "g_f2=$(printf '\272\317\262\242\n' | grep -Fc -f pats2.bin):$?"
echo "g_ps=$(printf '\272\317\262\242\n' | grep -c -f <(printf '\272\317')):$?"
echo "g_u16=$(cat u16.bin | grep -aFc -f u16.bin):$?"
echo "g_bt=$(printf 'a\tb\natb\n' | grep '\t'):$(printf 'a\tb\natb\n' | grep -E '\t'):$(printf 'a\tb\natb\n' | grep -P '\t' | tr '\t' 'T')"
"#,
        ],
        0,
        concat!(
            "i15_1= ba cf\n",
            "i15_2= ba cf\n",
            "i15_3= ba cf b2 a2\n",
            "i15_4= ba cf b2 a2\n",
            "i15_5= 58 cf b2 a2\n",
            "i15_u= e5 90 88\n",
            "g_bre=1:0\n",
            "g_fix=1:0\n",
            "g_txt=1:0\n",
            "g_igb=1:0\n",
            "g_ics=1:0\n",
            "g_ere=1:0\n",
            "g_cls= ba cf 0a\n",
            "g_pcr=1:0\n",
            "g_bkr=1:0\n",
            "g_f1=1:0\n",
            "g_f2=1:0\n",
            "g_ps=1:0\n",
            "g_u16=1:0\n",
            "g_bt=atb:atb:aTb\n",
        ),
    );
}

#[test]
fn issue_17_regex_grep_awk_sed_regressions() {
    let w = Work::new();
    w.check(
        &[
            "-c",
            r#"
# 1. Regex [!a] and [!] match literal '!' (never negation), while shell glob [!a] keeps negating
printf 'a\nb\n!\n' > bang.txt
echo "g_bre=$(grep '[!a]' bang.txt | tr '\n' ',')"
echo "g_ere=$(grep -E '[!a]' bang.txt | tr '\n' ',')"
echo "g_one=$(grep '[!]' bang.txt),$(grep -E '[!]' bang.txt),$(grep -P '[!]' bang.txt)"
echo "g_bkr=$(printf '!!\nbb\n' | grep -E '([!a])\1')"
echo "sed_b=$(printf 'a!b?c\n' | sed 's/[!?]//g'):$(printf 'a!b?c\n' | sed -E 's/[!?]+/X/g'):$(printf 'a!b\n' | sed 's/[!]/_/g'):$(printf 'a!b\n' | sed -E 's/[!]/_/g')"
echo "awk_b=$(awk '/[!a]/' bang.txt | tr '\n' ',')$(printf 'a!b\n' | awk '{gsub(/[!]/, "_"); print}')"
[[ b =~ ^[!a]$ ]] && r_re=match || r_re=no
[[ '!' =~ ^[!a]$ ]] && r_re2=match || r_re2=no
case b in [!a]) r_gl=neg;; *) r_gl=lit;; esac
echo "sh_b=$r_re:$r_re2:$r_gl"

# 2. grep -F multi-pattern leftmost-longest & -wF shorter-prefix word-boundary fallback
seq 100 > ids.txt
echo "gf_seq=$(grep -cwF -f ids.txt ids.txt)"
echo "gf_o1=$(printf 'select id_user\n' | grep -oF -e id -e id_user)"
echo "gf_o2=$(printf 'abcdef\n' | grep -oF -e abc -e abcde -e ab)"
echo "gf_o3=$(printf 'abc\n' | grep -oF -e ab -e bc)"
echo "gf_ow=$(printf 'a-bc\n' | grep -owF -e a-b -e a)"
echo "gf_iw=$(printf 'A-bc\n' | grep -iowF -e a-b -e a)"
echo "gf_emp=$(printf 'abc\n' | grep -oF -e '' -e abc)"

# 3. awk regex escapes inside/outside [...] (literal /.../ and dynamic string regex) + string \xHH
printf 'first cut\nfirst\t \n' | awk '{sub(/[ \t]+$/, ""); print "<" $0 ">"}'
printf "max isn't 5\n" | awk '{gsub(/[\x27]/, "_"); print}'
printf "max isn't 5\n" | awk '{gsub(/[\047]/, "_"); print}'
printf "max isn't 5\n" | awk '{gsub(/\047/, "_"); print}'
printf 'a]b\\c\n' | awk '{gsub(/[a\]b]/, "_"); print}'
printf 'a-bc\\d\n' | awk '{gsub(/[a\-c]/, "_"); print}'
printf 'a^b\\c\n' | awk '{gsub(/[\^a]/, "_"); print}'
printf 'a\tb\\tc\n' | awk '{gsub(/[\\t]/, "_"); print}'
printf 'a\ab\bc\fd\ve\n' | awk '{gsub(/[\a\b\f\v]/, "_"); print}'
printf 'first\t \n' | awk '{sub("[ \\t]+$", ""); print "<" $0 ">"}'
printf "isn't\n" | awk '{gsub("[\\x27]", "_"); print}'
printf "isn't\n" | awk '{gsub("[\\047]", "_"); print}'
awk 'BEGIN{s="\x27"; printf "str_x=%s\n", s}'
printf 'a\tb\n' | awk -F'\x09' '{print "fs=" $1 "|" $2}'

# 4. sed GNU escapes inside/outside [...], addresses, replacement, y///, and [a\] bracket parsing
printf "max isn't 5\n" | sed 's/[\x27]//g'
printf "isn''t\n" | sed -E 's/[\x27]+/_/g'
printf '%s\n' "a\\x27'" | sed 's/[\\x27]/_/g'
printf 'a\tb\\tc\n' | sed 's/[\t]/_/g'
printf 'a\tb\\tc\n' | sed 's/[\\t]/_/g'
printf 'a\rb\ac\n' | sed 's/[\r\a]/_/g'
printf 'a\fb\vc\n' | sed 's/[\f\v]/_/g'
printf "a'b\\o047\n" | sed 's/[\o047]/_/g'
printf "a'b\\d39\n" | sed 's/[\d39]/_/g'
printf 'a\001b\n' | sed 's/[\cA]/_/g'
printf "a'b\n" | sed 's/\o047/_/g'
printf "a'b\n" | sed 's/\d39/_/g'
printf "isn't\nok\n" | sed '/[\x27]/d'
printf 'a\\b\n' | sed 's/[a\]/_/g'
printf 'ab\n' | sed 's/a/\o047/; s/b/\d098/'
printf "a'b\n" | sed 'y/\x27/_/'
printf 'a\200b\n' | sed 's/[\x80]/_/g'
# Keep POSIX grep [...] backslash literal!
echo "g_brt=$(printf 'a\tb\natb\n' | grep '[\t]'):$(printf 'a\\b\n' | grep -E '[\t]')"
"#,
        ],
        0,
        concat!(
            "g_bre=a,!,\n",
            "g_ere=a,!,\n",
            "g_one=!,!,!\n",
            "g_bkr=!!\n",
            "sed_b=abc:aXbXc:a_b:a_b\n",
            "awk_b=a,!,a_b\n",
            "sh_b=no:match:neg\n",
            "gf_seq=100\n",
            "gf_o1=id_user\n",
            "gf_o2=abcde\n",
            "gf_o3=ab\n",
            "gf_ow=a\n",
            "gf_iw=A\n",
            "gf_emp=abc\n",
            "<first cut>\n",
            "<first>\n",
            "max isn_t 5\n",
            "max isn_t 5\n",
            "max isn_t 5\n",
            "___\\c\n",
            "__b_\\d\n",
            "__b\\c\n",
            "a\tb__c\n",
            "a_b_c_d_e\n",
            "<first>\n",
            "isn_t\n",
            "isn_t\n",
            "str_x='\n",
            "fs=a|b\n",
            "max isnt 5\n",
            "isn_t\n",
            "a____'\n",
            "a_b\\tc\n",
            "a\tb__c\n",
            "a_b_c\n",
            "a_b_c\n",
            "a_b\\o047\n",
            "a_b\\d39\n",
            "a_b\n",
            "a_b\n",
            "a_b\n",
            "ok\n",
            "__b\n",
            "'b\n",
            "a_b\n",
            "a_b\n",
            "g_brt=atb:a\\b\n",
        ),
    );
}

#[test]
fn handoff_cp936_path_and_reversible_raw_bytes_regressions() {
    let w = Work::new();

    // P2: Reversible raw-byte codec (U+10FF7F / U+10FF80 / U+10FFFF never collide with raw 0x80..0xFF)
    w.check(
        &[
            "-c",
            r#"
# 1. Exact round-trips for literal U+10FF80, lone 0x80, U+10FF80+0x80, U+10FF7F, U+10FFFF, GBK, UTF-8
v_pua=$(printf '\364\217\276\200')
v_raw=$(printf '\200')
v_mix=$(printf '\364\217\276\200\200')
v_esc=$(printf '\364\217\275\277')
v_max=$(printf '\364\217\277\277')
v_escmix=$(printf '\364\217\275\277\200')
v_gbk=$(printf '\272\317')
v_u8=$(printf '\345\220\210')

echo "b64_pua=$(printf '%s' "$v_pua" | base64 -w0)"
echo "b64_raw=$(printf '%s' "$v_raw" | base64 -w0)"
echo "b64_mix=$(printf '%s' "$v_mix" | base64 -w0)"
echo "b64_esc=$(printf '%s' "$v_esc" | base64 -w0)"
echo "b64_max=$(printf '%s' "$v_max" | base64 -w0)"
echo "b64_escmix=$(printf '%s' "$v_escmix" | base64 -w0)"
echo "b64_gbk=$(printf '%s' "$v_gbk" | base64 -w0)"
echo "b64_u8=$(printf '%s' "$v_u8" | base64 -w0)"

# 2. Concatenation composability, ${#v}, ${v:off:len}, read, mapfile, printf -v, $'\U0010FF80'
cat1="$v_pua$v_raw"
cat2="$v_raw$v_pua"
cat3="$v_esc$v_raw"
echo "cat=$(printf '%s' "$cat1" | base64 -w0):$(printf '%s' "$cat2" | base64 -w0):$(printf '%s' "$cat3" | base64 -w0)"
echo "len=${#v_pua}:${#v_raw}:${#cat1}:${#v_esc}"
echo "sub=$(printf '%s' "${cat1:0:1}" | base64 -w0):$(printf '%s' "${cat1:1:1}" | base64 -w0)"

IFS= read -r rv <<< "$v_mix"
mapfile -t ma <<< "$v_mix"
printf -v pv '%s' "$v_mix"
u_lit=$'\U0010FF80'
u_pf=$(printf '\U0010FF80')
echo "io=$(printf '%s' "$rv" | base64 -w0):$(printf '%s' "${ma[0]}" | base64 -w0):$(printf '%s' "$pv" | base64 -w0):$(printf '%s' "$u_lit" | base64 -w0):$(printf '%s' "$u_pf" | base64 -w0)"

# 3. Applet non-collision: awk, grep (-F / -E / [...] / backref), sed, basename, expr
echo "awk=$(printf '%s\n' "$v_pua" | awk '{print length($0)}' ):$(printf '%s\n' "$v_mix" | awk '{print}' | base64 -w0)"
echo "grep_pua=$(printf '%s\n' "$v_pua" | grep -Fc "$v_pua"):$(printf '%s\n' "$v_raw" | grep -Fc "$v_pua"):$(printf '%s\n' "$v_pua" | grep -Ec "[$v_pua]"):$(printf '%s\n' "$v_raw" | grep -Ec "[$v_pua]")"
echo "grep_raw=$(printf '%s\n' "$v_raw" | grep -Fxc "$v_raw"):$(printf '%s\n' "$v_pua" | grep -Fxc "$v_raw"):$(printf '%s\n' "$v_raw" | grep -Ec "^[$v_raw]$"):$(printf '%s\n' "$v_pua" | grep -Ec "^[$v_raw]$")"
echo "grep_bkr=$(printf '%s%s\n' "$v_pua" "$v_pua" | grep -Ec "($v_pua)\1"):$(printf '%s%s\n' "$v_raw" "$v_raw" | grep -Ec "($v_pua)\1"):$(printf '%s%s\n' "$v_raw" "$v_raw" | grep -Ec "($v_raw)\1")"
echo "sed=$(printf 'a\n' | sed "s/a/$v_pua/" | base64 -w0):$(printf '%s\n' "$v_pua" | sed "s/$v_pua/OK/"):$(printf '%s\n' "$v_raw" | sed "s/$v_pua/BAD/" | base64 -w0)"
echo "bn=$(basename "dir/$v_pua" | base64 -w0):$(printf '%s' "$(basename "dir/$v_pua")" | base64 -w0):$(expr length "$v_pua")"

# 4. Child flash-sh env inheritance (no double-escaping)
export v_pua v_raw v_mix
echo "sub_env=$(bash -c 'printf "%s" "$v_pua" | base64 -w0; printf ":"; printf "%s" "$v_raw" | base64 -w0; printf ":"; printf "%s" "$v_mix" | base64 -w0')"
"#,
        ],
        0,
        concat!(
            "b64_pua=9I++gA==\n",
            "b64_raw=gA==\n",
            "b64_mix=9I++gIA=\n",
            "b64_esc=9I+9vw==\n",
            "b64_max=9I+/vw==\n",
            "b64_escmix=9I+9v4A=\n",
            "b64_gbk=us8=\n",
            "b64_u8=5ZCI\n",
            "cat=9I++gIA=:gPSPvoA=:9I+9v4A=\n",
            "len=1:1:2:1\n",
            "sub=9I++gA==:gA==\n",
            "io=9I++gIA=:9I++gIA=:9I++gIA=:9I++gA==:9I++gA==\n",
            "awk=1:9I++gIAK\n",
            "grep_pua=1:0:1:0\n",
            "grep_raw=1:0:1:0\n",
            "grep_bkr=1:0:1\n",
            "sed=9I++gAo=:OK:gAo=\n",
            "bn=9I++gAo=:9I++gA==:1\n",
            "sub_env=9I++gA==:gA==:9I++gIA=\n",
        ),
    );

    // P1 (Windows CP936 host): raw CP936 filename bytes resolve at the Windows filesystem boundary
    // while keeping variable/pipe bytes exact, never rewriting valid UTF-8, and rejecting invalid bytes.
    #[cfg(windows)]
    {
        let acp = unsafe { windows_sys::Win32::Globalization::GetACP() };
        let oem = unsafe { windows_sys::Win32::Globalization::GetOEMCP() };
        if acp == 936 || oem == 936 {
            let w_cp = Work::new();
            w_cp.write("合并.txt", "OK\n");
            w_cp.write("合并 空格.txt", "SPACE_OK\n");
            w_cp.check(
                &[
                    "-c",
                    r#"
# Fixed CP936 bytes (ba cf b2 a2 = 合并; cf b2 is valid UTF-8 U+03F2)
f=$(printf '\272\317\262\242.txt')
echo "raw=$(printf '%s' "$f" | base64 -w0)"
test -f "$f"; echo "tf_cp936=$?"
echo "cat_cp936=$(cat "$f")"

# CP936 filename with space
fs=$(printf '\272\317\262\242 \277\325\270\361.txt')
test -f "$fs"; echo "tf_space=$?"
echo "cat_space=$(cat "$fs")"

# Built-in ls (valid UTF-8) still works and is never mis-decoded as GBK
fu=$(ls -1 | grep '^合并\.txt$')
test -f "$fu"; echo "tf_utf8=$?"
echo "cat_utf8=$(cat "$fu")"

# External cmd.exe dir /b
fc=$(cmd.exe /d /c dir /b | grep -F "$(printf '\272\317\262\242.txt')" || cmd.exe /d /c dir /b | grep '^合并\.txt$')
test -f "$fc"; echo "tf_cmd=$?"
echo "cat_cmd=$(cat "$fc")"

# Missing CP936 path & undecodable invalid bytes both fail cleanly with rc=1
fm=$(printf '\272\317\262\242_missing.txt')
test -f "$fm"; echo "tf_miss=$?"
fb=$(printf '\377\376.txt')
test -f "$fb"; echo "tf_bad=$?"
ft=$(printf '\272')
test -f "$ft"; echo "tf_trunc=$?"
"#,
                ],
                0,
                concat!(
                    "raw=us+yoi50eHQ=\n",
                    "tf_cp936=0\n",
                    "cat_cp936=OK\n",
                    "tf_space=0\n",
                    "cat_space=SPACE_OK\n",
                    "tf_utf8=0\n",
                    "cat_utf8=OK\n",
                    "tf_cmd=0\n",
                    "cat_cmd=OK\n",
                    "tf_miss=1\n",
                    "tf_bad=1\n",
                    "tf_trunc=1\n",
                ),
            );
        }
    }
}

#[test]
fn env_strips_flash_sh_applet_before_spawning_non_applets() {
    let w = Work::new();
    w.write("src", "secret-payload\n");
    let exe = env!("CARGO_BIN_EXE_flash-sh");

    // 1. is_self_shell branch: `env FLASH_SH_APPLET=1 bash -c 'echo ok'` must run as a shell, not applet mode.
    w.check_env(
        &["-c", "env FLASH_SH_APPLET=1 bash -c 'echo ok'"],
        &[("FLASH_SH_SELF_SH", "1")],
        0,
        "ok\n",
    );

    // 2. is_self_shell branch: `env FLASH_SH_APPLET=1 bash cp src dst` must NOT execute the `cp` applet;
    //    it must treat `cp` as a script path, fail with missing file (127), and leave `dst` untouched.
    let o = w.check_env(
        &["-c", "env FLASH_SH_APPLET=1 bash cp src dst"],
        &[("FLASH_SH_SELF_SH", "1")],
        127,
        "",
    );
    assert!(
        !w.0.join("dst").exists(),
        "env FLASH_SH_APPLET=1 bash cp src dst must not copy src to dst: {o:?}"
    );

    // 3. else branch (direct executable path): `env FLASH_SH_APPLET=1 "$EXE" -c 'echo ok'` works
    //    and `env FLASH_SH_APPLET=1 "$EXE" cp src dst` must NOT execute the `cp` applet.
    w.check_env(
        &["-c", r#"env FLASH_SH_APPLET=1 "$FLASH_SH_BIN" -c 'echo ok'"#],
        &[("FLASH_SH_BIN", exe)],
        0,
        "ok\n",
    );
    let o2 = w.check_env(
        &["-c", r#"env FLASH_SH_APPLET=1 "$FLASH_SH_BIN" cp src dst"#],
        &[("FLASH_SH_BIN", exe)],
        127,
        "",
    );
    assert!(
        !w.0.join("dst").exists(),
        "env FLASH_SH_APPLET=1 <exe> cp src dst must not copy src to dst: {o2:?}"
    );

    // 4. Builtin-fallback branch (on Windows where `echo` is not a standalone binary): must also strip FLASH_SH_APPLET.
    w.check_env(
        &["-c", "env FLASH_SH_APPLET=1 echo ok"],
        &[("FLASH_SH_SELF_SH", "1")],
        0,
        "ok\n",
    );
}

#[test]
fn r14_sed_y_plain_delimiter_no_bracket_mode() {
    let w = Work::new();
    // P0-02: `y` transliterate sets are plain strings, NEVER regex `[...]` bracket expressions.
    w.check(&["-c", r#"printf '[a]\n' | sed 'y/[/a/'"#], 0, "aa]\n");
    w.check(&["-c", r#"printf '[x]\n' | sed 'y/[/A/;y/]/B/'"#], 0, "AxB\n");
    w.check(&["-c", r#"printf '/[\\\n' | sed 'y/\/[\\/X]Y/'"#], 0, "X]Y\n");
    w.check(&["-c", r#"printf 'a\nb\n' | sed 'N;y/\n/:/'"#], 0, "a:b\n");

    // `y/[/a]/aaaa/` must NOT swallow `/` inside `[...]`: from="[" (len 1), to="a]" (len 2) -> error!
    let o = w.check(&["-c", r#"printf '[a]\n' | sed 'y/[/a]/aaaa/'"#], 1, "");
    let stderr = String::from_utf8_lossy(&o.stderr);
    assert!(
        stderr.contains("not the same length"),
        "sed y/[/a]/aaaa/ must fail with mismatched length, not enter bracket mode: stderr={stderr:?}"
    );
}

#[test]
fn r14_awk_find_xargs_raw_byte_and_pua_env_encoding() {
    let w = Work::new();
    w.write("f.txt", "hello\n");

    let script = r#"
v_raw=$(printf '\200')
v_gbk=$(printf '\272\317')
v_pua=$(printf '\364\217\276\200')
v_esc=$(printf '\364\217\275\277')
v_mix=$(printf '\364\217\276\200\200')
export v_raw v_gbk v_pua v_esc v_mix

# 1. awk system() must preserve raw bytes & U+10FF7F..U+10FFFF without leaking f4 8f be 80
awk 'BEGIN { system("printf \"%s\" \"$v_raw\" | base64 -w0; printf \":\"; printf \"%s\" \"$v_gbk\" | base64 -w0; printf \":\"; printf \"%s\" \"$v_pua\" | base64 -w0; printf \":\"; printf \"%s\" \"$v_esc\" | base64 -w0; printf \":\"; printf \"%s\" \"$v_mix\" | base64 -w0; echo") }'

# 2. User-exported FLASH_SH_ENCODED=0 or =1 must NOT mis-toggle awk child decoding
FLASH_SH_ENCODED=0 awk 'BEGIN { system("printf \"%s\" \"$v_raw\" | base64 -w0; printf \":\"; printf \"%s\" \"$v_pua\" | base64 -w0; echo") }'
FLASH_SH_ENCODED=1 awk 'BEGIN { system("printf \"%s\" \"$v_raw\" | base64 -w0; printf \":\"; printf \"%s\" \"$v_pua\" | base64 -w0; echo") }'

# 3. awk command getline must also preserve raw bytes & PUA scalars
awk 'BEGIN { cmd = "printf \"%s\" \"$v_raw\" | base64 -w0; printf \":\"; printf \"%s\" \"$v_pua\" | base64 -w0"; cmd | getline r; close(cmd); print r }'

# 4. find -exec must strip FLASH_SH_APPLET and propagate FLASH_SH_ENCODED consistently
find f.txt -exec bash -c 'printf "%s" "$v_raw" | base64 -w0; printf ":"; printf "%s" "$v_gbk" | base64 -w0; printf ":"; printf "%s" "$v_pua" | base64 -w0; printf ":"; printf "%s" "$v_mix" | base64 -w0; printf ":"; printf "%s" "$1" | base64 -w0; echo' _ "$v_pua" \;

# 5. xargs must propagate FLASH_SH_ENCODED for both env vars and stdin items
printf '%s\n' "$v_pua" | xargs -I{} bash -c 'printf "%s" "$v_raw" | base64 -w0; printf ":"; printf "%s" "$v_gbk" | base64 -w0; printf ":"; printf "%s" "$v_pua" | base64 -w0; printf ":"; printf "%s" "$1" | base64 -w0; echo' _ {}
printf '%s\n' "$v_raw" | xargs -I{} bash -c 'printf "%s" "$1" | base64 -w0; echo' _ {}
"#;
    let expected = concat!(
        "gA==:us8=:9I++gA==:9I+9vw==:9I++gIA=\n",
        "gA==:9I++gA==\n",
        "gA==:9I++gA==\n",
        "gA==:9I++gA==\n",
        "gA==:us8=:9I++gA==:9I++gIA=:9I++gA==\n",
        "gA==:us8=:9I++gA==:9I++gA==\n",
        "gA==\n",
    );

    // Default (in-process fast path for awk)
    w.check_env(&["-c", script], &[("FLASH_SH_SELF_SH", "1")], 0, expected);
    // Out-of-process applet path (`FLASH_SH_NO_INPROC=1`)
    w.check_env(
        &["-c", script],
        &[("FLASH_SH_SELF_SH", "1"), ("FLASH_SH_NO_INPROC", "1")],
        0,
        expected,
    );
}

#[test]
fn r14_sed_exec_inherits_shell_exported_env() {
    let w = Work::new();
    w.write("script.sed", "s/a/echo \"$MYVAR\"/e\n");
    w.write("in.txt", "a\n");

    let script = r#"
export MYVAR=hello_world
printf 'a\n' | sed 's/a/echo "$MYVAR"/e'
printf 'a\n' | sed -n '1e echo "$MYVAR"'
printf 'a\n' | sed -f script.sed
MYVAR=inline_temp sed 's/a/echo "$MYVAR"/e' in.txt
v_raw=$(printf '\200')
v_pua=$(printf '\364\217\276\200')
export v_raw v_pua
printf 'a\n' | sed 's/a/printf "%s" "$v_raw" | base64 -w0/e'
printf 'a\n' | sed 's/a/printf "%s" "$v_pua" | base64 -w0/e'
"#;
    let expected = concat!(
        "hello_world\n",
        "hello_world\n",
        "hello_world\n",
        "inline_temp\n",
        "gA==\n",
        "9I++gA==\n",
    );

    w.check(&["-c", script], 0, expected);
    w.check_env(&["-c", script], &[("FLASH_SH_NO_INPROC", "1")], 0, expected);
}

#[test]
fn r14_env_respects_effective_env_list_flags() {
    let w = Work::new();
    w.write("sample.txt", "from_applet\n");

    // Setting FLASH_SH_NO_APPLETS=1 in `env -i` must bypass builtin `cat` applet (empty PATH -> 127)
    w.check_env(
        &["-c", "env -i PATH= FLASH_SH_NO_APPLETS=1 cat sample.txt"],
        &[("PATH", "")],
        127,
        "",
    );

    // Keeping inherited FLASH_SH_NO_APPLETS=1 in `env` with empty PATH also bypasses builtin `cat` (127)
    w.check_env(
        &["-c", "env cat sample.txt"],
        &[("PATH", ""), ("FLASH_SH_NO_APPLETS", "1")],
        127,
        "",
    );

    // Unsetting FLASH_SH_NO_APPLETS via `-u` or `-i` must re-enable builtin `cat` applet even when inherited
    w.check_env(
        &["-c", "env -u FLASH_SH_NO_APPLETS cat sample.txt"],
        &[("PATH", ""), ("FLASH_SH_NO_APPLETS", "1")],
        0,
        "from_applet\n",
    );
    w.check_env(
        &["-c", "env -i PATH= cat sample.txt"],
        &[("PATH", ""), ("FLASH_SH_NO_APPLETS", "1")],
        0,
        "from_applet\n",
    );

    // Setting FLASH_SH_SELF_SH=0 in `env -i` must disable self-shell `sh` (empty PATH -> 127)
    w.check_env(
        &["-c", "env -i PATH= FLASH_SH_SELF_SH=0 sh -c 'echo ok'"],
        &[("PATH", "")],
        127,
        "",
    );

    // Setting FLASH_SH_SELF_SH=1 in `env` must enable self-shell `sh` even when inherited FLASH_SH_SELF_SH=0
    w.check_env(
        &["-c", "env -i PATH= FLASH_SH_SELF_SH=1 sh -c 'echo ok'"],
        &[("PATH", ""), ("FLASH_SH_SELF_SH", "0")],
        0,
        "ok\n",
    );
}
