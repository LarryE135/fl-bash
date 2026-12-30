//! Wave R10-1A regressions exercised through the real shell and applet launch paths.
use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

struct Work(PathBuf);

impl Work {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let root = std::env::temp_dir().join(format!(
            "flash-r10-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&root).unwrap();
        Self(root)
    }

    fn shell(&self) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_flash-sh"));
        c.current_dir(&self.0).env("LC_ALL", "C.UTF-8");
        for k in [
            "BASH_ENV",
            "FLASH_SH_APPLET",
            "FLASH_SH_ENCODED",
            "FLASH_SH_NO_INPROC",
            "FLASH_SH_TEMP_OVERRIDE",
            "POSIXLY_CORRECT",
            "TMPDIR",
        ] {
            c.env_remove(k);
        }
        c.args(["--timeout", "10", "-c"]);
        c
    }

    fn run(&self, script: &str, rc: i32) -> Output {
        let out = self.shell().arg(script).output().unwrap();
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
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn nounset_lengths_abort_the_subshell() {
    let w = Work::new();
    for init in ["unset a", "a=scalar"] {
        let out = w.run(
            &format!(r#"(set -u; {init}; echo "${{#a[@]}}"; echo AFTER); echo $?"#),
            0,
        );
        assert_eq!(out.stdout, b"1\n");
        assert!(String::from_utf8_lossy(&out.stderr).contains("unbound variable"));
    }
    let out = w.run("set -u; unset a; echo ${#a[@]}; echo AFTER", 1);
    assert!(out.stdout.is_empty() && !out.stderr.is_empty());
    w.check("set -u; a=(); echo ${#a[@]}", "0\n");
}

#[cfg(windows)]
#[test]
fn subshell_can_probe_and_signal_its_parent() {
    Work::new().check(
        r#"(kill -0 $$); echo alive=$?
trap 'echo caught' USR1; (kill -USR1 $$); echo after
trap '' USR1; (kill -USR1 $$); echo ignored"#,
        "alive=0\ncaught\nafter\nignored\n",
    );
}

#[test]
fn scalar_locals_snapshot_the_outer_frame_and_positional_args() {
    let w = Work::new();
    w.check(
        r#"x=outer
f(){ local x="$x"; echo "$x"; local x=again; echo "$x"; }
g(){ local x=$1; local y="$9"; echo "<$x><$y>"; }
f; g "a b" 2 3 4 5 6 7 8 "c d"; g; echo "$x"
h(){ local x=$1; r=$((r+x)); }
for ((i=0;i<100;i++)); do h "$i"; done; echo "$r""#,
        "outer\nagain\n<a b><c d>\n<><>\nouter\n4950\n",
    );
    let out = w.run("(set -u; f(){ local x=$1; echo BAD; }; f)", 1);
    assert!(out.stdout.is_empty() && !out.stderr.is_empty());
}

#[test]
fn while_read_arithmetic_preserves_the_input() {
    Work::new().check(
        r#"sum=0
while IFS= read -r x; do ((sum+=x)); done <<< $'1\n2\n30'
echo "$sum"; while IFS= read -r x; do echo $(($x + 2)); done <<< 5"#,
        "33\n7\n",
    );
}

#[test]
fn indexed_declarations_shadow_an_outer_assoc() {
    Work::new().check(
        r#"declare -A m=([key]=old); w='one two'
f(){ local -a m=($w); echo "${#m[@]}:${m[1]}"; }
g(){ local m=($w); echo "${#m[@]}:${m[1]}"; }
h(){ declare -a m=($w); echo "${#m[@]}:${m[1]}"; }
f; g; h; echo "${m[key]}"
j(){ local -A m; local m=([k]=$w); echo "${m[k]}"; }
j; shopt -s localvar_inherit
k(){ local m=([k]=$w); echo "${m[k]}"; }; k"#,
        "2:two\n2:two\n2:two\nold\none two\none two\n",
    );
}

#[test]
fn quotes_in_arithmetic_depend_on_the_array_type() {
    let w = Work::new();
    for script in [
        "echo $(( '1' ))",
        "echo $(( '1+2' ))",
        "a=3; echo $(( 'a' ))",
        "(( '1' ))",
        "a=(ok); echo $(( a['0'] ))",
        "a=(ok); echo ${a['0']}",
        "a=(7); echo $((${a['0']} + 1))",
        "a=(7); ((n=${a['0']}))",
        "unset a; echo ${a['0']:-MISS}",
        "a=(ok); a['0']=NEW",
        r#"declare -A m; m['a]b']=7; echo $(( m["a]b"] ))"#,
    ] {
        let out = w.run(script, 1);
        assert!(out.stdout.is_empty() && !out.stderr.is_empty(), "{script}: {out:?}");
    }
    w.check(
        r#"declare -A m; m['a b']=2; ((m['a b']+=1)); ((m['a]b']+=2))
k='a]b'; echo "${m['a b']} $((m[$k])) ${m['a]b']}""#,
        "3 2 2\n",
    );
}

#[test]
fn extglob_repetitions_do_not_consume_the_nesting_budget() {
    let s = "abc".repeat(150);
    Work::new().check(
        &format!(
            r#"shopt -s extglob
s={s}; [[ $s == +(a|bc) ]] && echo plus
case $s in *(a|bc)) echo star;; esac
echo "${{s/+(a|bc)/OK}}"
[[ ${{s}}z == +(a|ab|bc)z ]] && echo suffix
[[ $s == +(|a|bc) ]] && echo empty
[[ ${{s}}x == *(a|bc) ]] || echo miss"#
        ),
        "plus\nstar\nOK\nsuffix\nempty\nmiss\n",
    );
}

#[cfg(windows)]
#[test]
fn cmd_echo_does_not_receive_msys_glob_quotes() {
    let out = Work::new().run(r#"CmD.ExE //c echo 'a*b' '?' '[x]' '{x}' "a'b" '~' '@foo'"#, 0);
    assert_eq!(
        String::from_utf8_lossy(&out.stdout).trim_end(),
        "a*b ? [x] {x} a'b ~ @foo"
    );
}

#[test]
fn substitution_distinguishes_unset_empty_and_nullable_extglobs() {
    Work::new().check(
        r#"unset u; e=; shopt -s extglob
echo "<${u/*/Z}><${u//*/Z}><${u/#*/Z}><${u/%*/Z}><${u/#/Z}><${u/%/Z}>"
pat='*(a)'; echo "<${e/@(|a)/Z}><${e//*/Z}><${e//$pat/Z}><${e/#/Z}><${e/%/Z}>""#,
        "<><><><><><>\n<><Z><Z><Z><Z>\n",
    );
}

#[test]
fn quoted_array_appends_preserve_field_boundaries() {
    Work::new().check(
        r#"a=(); set --; arr=(); a+=("$@"); a+=("${arr[@]}"); echo "${#a[@]}"
set -- 'a b' '' c; arr=('a b' c d); a+=("$@"); a+=("${arr[@]}")
a+=("${arr[@]+"${arr[@]}"}"); a+=("${arr[@]:1:2}"); a+=("${arr[@]/a/X}")
printf '<%s>' "${a[@]}"; echo
declare -A m=([aa]=1 [bb]=2); a=(); a+=("${!m[@]}"); echo "${#a[@]}""#,
        "0\n<a b><><c><a b><c><d><a b><c><d><c><d><X b><c><d>\n2\n",
    );
}

#[test]
fn nameref_compound_writes_create_the_final_target() {
    Work::new().check(
        r#"r=global; unset t u
f(){ local -n r=link; local -n link=t; r=(one two); r+=(three); }
g(){ local -n r=u; r+=([3]=four five); }
f; g; echo "$r:${t[*]}:${u[3]}:${u[4]}""#,
        "global:one two three:four:five\n",
    );
}

#[test]
fn background_signals_respect_caught_ignored_and_default_dispositions() {
    let w = Work::new();
    w.check(
        r#"( trap 'echo BG; exit 37' TERM; echo ready >ready; while :; do sleep 2; done ) &
p=$!; until [[ -s ready ]]; do sleep 0.01; done; kill -TERM $p; wait $p; echo "caught=$?"
{ trap '' TERM; echo ready >ignore; sleep 0.2; echo OK; } &
p=$!; until [[ -s ignore ]]; do sleep 0.01; done; kill -TERM $p; wait $p; echo "ignored=$?"
{ sleep 2; echo BAD; } & p=$!; kill -TERM $p; wait $p; echo "default=$?""#,
        "BG\ncaught=37\nOK\nignored=0\ndefault=143\n",
    );
}

#[test]
fn job_traps_interrupt_wait_and_arithmetic_loops() {
    Work::new().check(
        r#"{ trap 'echo WAIT; exit 33' TERM; sleep 2 & echo ready >waiting; wait; echo BAD; } &
p=$!; until [[ -s waiting ]]; do sleep 0.01; done; kill -TERM $p; wait $p; echo $?
{ trap 'echo LOOP; exit 34' TERM; echo ready >loop; for ((i=0;i<1000000000;i++)); do ((x++)); done; } &
p=$!; until [[ -s loop ]]; do sleep 0.01; done; kill -TERM $p; wait -n; echo $?"#,
        "WAIT\n33\nLOOP\n34\n",
    );
}

#[cfg(windows)]
#[test]
fn scoped_temp_agrees_for_redirection_applets_and_mktemp() {
    for standalone in [false, true] {
        for setup in ["export TEMP=$PWD/B", "local TMPDIR=$PWD/B; export TMPDIR"] {
            let w = Work::new();
            for name in ["A", "B"] {
                fs::create_dir(w.0.join(name)).unwrap();
            }
            let mut c = w.shell();
            c.env("TMPDIR", w.0.join("A"));
            if standalone {
                c.env("FLASH_SH_NO_INPROC", "1");
            }
            let out = c
                .arg(format!(r#"f() {{ {setup}; echo hi >/tmp/f; cat /tmp/f; mktemp; }}; f"#))
                .output()
                .unwrap();
            assert!(out.status.success() && out.stderr.is_empty(), "{setup}: {out:?}");
            let stdout = String::from_utf8(out.stdout).unwrap();
            assert!(
                stdout.starts_with("hi\n") && stdout.replace('\\', "/").contains("/B/"),
                "{stdout}"
            );
            assert_eq!(fs::read(w.0.join("B/f")).unwrap(), b"hi\n");
            assert_eq!(fs::read_dir(w.0.join("B")).unwrap().count(), 2);
            assert_eq!(fs::read_dir(w.0.join("A")).unwrap().count(), 0);
        }
    }
}

#[cfg(windows)]
#[test]
fn returning_from_a_local_temp_override_restores_priority() {
    let w = Work::new();
    for name in ["A", "B", "C"] {
        fs::create_dir(w.0.join(name)).unwrap();
    }
    let out = w
        .shell()
        .env("TMPDIR", w.0.join("A"))
        .arg(
            r#"
export TEMP="$PWD/B"
f(){ local TMPDIR="$PWD/C"; export TMPDIR; echo inner >/tmp/inner; }
f; echo outer >/tmp/outer"#,
        )
        .output()
        .unwrap();
    assert!(out.status.success() && out.stderr.is_empty(), "{out:?}");
    assert_eq!(fs::read(w.0.join("C/inner")).unwrap(), b"inner\n");
    assert_eq!(fs::read(w.0.join("B/outer")).unwrap(), b"outer\n");
}

#[cfg(unix)]
#[test]
fn ignored_signals_survive_external_exec() {
    Work::new().check(r#"trap '' USR1; /bin/sh -c 'kill -USR1 $$; echo OK'"#, "OK\n");
}

#[cfg(unix)]
#[test]
fn glob_and_paths_round_trip_non_utf8_names() {
    use std::os::unix::ffi::OsStrExt;
    let w = Work::new();
    let dir = w.0.join(std::ffi::OsStr::from_bytes(b"d\xfe"));
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join(std::ffi::OsStr::from_bytes(b"f\x80")), b"value\n").unwrap();
    let out = w.run("shopt -s globstar; printf '%s\\n' **/f*; cat d*/f*; cd d*; pwd", 0);
    assert!(out.stdout.starts_with(b"d\xfe/f\x80\nvalue\n"), "{out:?}");
    assert!(out.stdout.ends_with(b"/d\xfe\n"), "{out:?}");
}

#[test]
fn array_attributes_can_only_be_removed_cross_type() {
    Work::new().check(
        r#"a=(one); declare -A m=([k]=two)
declare +A a; echo $?; declare +a m; echo $?
declare +a a 2>/dev/null; echo $?; declare +A m 2>/dev/null; echo $?
echo "${a[0]} ${m[k]}""#,
        "0\n0\n1\n1\none two\n",
    );
}

#[test]
fn declaration_indices_expand_parameters_before_binding() {
    Work::new().check(
        r#"i=1; f(){ local i=5 a[$i]=99 b[i]=88; echo "${a[1]} ${b[5]}"; }; f"#,
        "99 88\n",
    );
}

#[test]
fn dynamic_nameref_observes_the_real_pipeline_status() {
    let w = Work::new();
    fs::write(w.0.join("input"), "yes\n".repeat(300_000)).unwrap();
    let script = r#"n=PIPE; declare -n p="${n}STATUS"
cat input | grep -q yes; echo "${p[*]}"
sort input | head -n 1; echo "${p[*]}""#;
    let normal = w.run(script, 0);
    let child = w.shell().env("FLASH_SH_NO_INPROC", "1").arg(script).output().unwrap();
    assert!(child.status.success(), "{child:?}");
    assert_eq!(normal.stdout, child.stdout);
    assert_eq!(normal.stdout, b"141 0\nyes\n141 0\n");
}

#[test]
fn register_rollback_preserves_only_completed_writes() {
    let w = Work::new();
    for script in [
        r#"unset x; for ((i=0;(1/0),(x=5);i++)); do ((i++)); done; echo "${x-unset}""#,
        r#"unset x; for ((i=0;i<2;(1/0),(x=5))); do ((i++)); done; echo "${x-unset}""#,
    ] {
        let out = w.run(script, 0);
        assert_eq!(out.stdout, b"unset\n");
        assert!(String::from_utf8_lossy(&out.stderr).contains("division by 0"));
    }
    let out = w.run(
        r#"unset x; for ((i=0;i<2;(x=7),(1/0))); do ((i++)); done; echo "$x:$i""#,
        0,
    );
    assert_eq!(out.stdout, b"7:1\n");
}

#[test]
fn positive_infinite_timeout_and_kill_after_are_disabled() {
    let w = Work::new();
    for duration in ["+inf", "inf", "infinity", "1e308m", "-k inf 2"] {
        w.check(&format!("timeout {duration} echo OK"), "OK\n");
    }
    for duration in ["NaN", "-- -1", "-- -inf", "-k NaN 2"] {
        assert!(!w.run(&format!("timeout {duration} echo BAD"), 125).stderr.is_empty());
    }
}
