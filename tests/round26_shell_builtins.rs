//! Round 25 B2 shell and builtin cases, exercised through both CLI dispatch modes.
use std::fs;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

fn check(script: &str, status: i32, stdout: &str) {
    check_err(script, status, stdout, "");
}

fn check_err(script: &str, status: i32, stdout: &str, stderr: &str) {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    for external in [false, true] {
        let dir = std::env::temp_dir().join(format!(
            "flash-r26-shell-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&dir).unwrap();
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_flash-sh"));
        for key in [
            "FLASH_SH_NO_INPROC",
            "BASH_ENV",
            "BASHOPTS",
            "SHELLOPTS",
            "POSIXLY_CORRECT",
            "BASH_ARGV0",
            "R25_ONLY",
            "R25_X",
        ] {
            cmd.env_remove(key);
        }
        if external {
            cmd.env("FLASH_SH_NO_INPROC", "1");
        }
        let out = cmd
            .current_dir(&dir)
            .env("LC_ALL", "C")
            .args(["--timeout", "10", "-c", script, "flash-sh"])
            .output()
            .unwrap();
        fs::remove_dir_all(&dir).unwrap();
        let context = format!("external={external} {script}\n{out:?}");
        assert_eq!(out.status.code(), Some(status), "{context}");
        assert_eq!(String::from_utf8_lossy(&out.stdout), stdout, "{context}");
        assert_eq!(String::from_utf8_lossy(&out.stderr), stderr, "{context}");
    }
}

#[test]
fn b2_01_indexed_arithmetic_and_scalar_writes_choose_different_frames() {
    check(
        r#"x=(2); declare -n r=x
f(){ local x=(5); g; echo "$x"; }
g(){ local -n s=r; ((++s)); }
f; echo "$x""#,
        0,
        "6\n2\n",
    );
    check(
        r#"x=2; declare -n r=x; f(){ local x=(5 6); g; echo "${x[*]}"; }
g(){ local -n s=r; ((s+=3)); let s++; }; f; echo "$x""#,
        0,
        "9 6\n2\n",
    );
    check(
        r#"x=2; declare -n r=x; f(){ local x=5; g; echo "$x"; }
g(){ local -n s=r; ((s+=3)); }; f; echo "$x""#,
        0,
        "5\n8\n",
    );
}

#[test]
fn b2_02_argv0_preserves_attributes_and_local_scope() {
    check_err(
        "readonly BASH_ARGV0; BASH_ARGV0=new",
        1,
        "",
        "flash-sh: line 1: BASH_ARGV0: readonly variable\n",
    );
    check(r#"declare -p BASH_ARGV0; export BASH_ARGV0=outer
f(){ local BASH_ARGV0=inner; echo "$0:$BASH_ARGV0"; }; f
echo "$0:$BASH_ARGV0:${BASH_ARGV0@a}"; declare -p BASH_ARGV0"#, 0,
        "declare -- BASH_ARGV0=\"flash-sh\"\nouter:inner\nouter:outer:x\ndeclare -x BASH_ARGV0=\"outer\"\n");
    check(
        r#"BASH_ARGV0=A; BASH_ARGV0+=B; echo "$0:${BASH_ARGV0@A}"
BASH_ARGV0=C; : "$BASH_ARGV0"; BASH_ARGV0+=D; echo "$0"
unset BASH_ARGV0; BASH_ARGV0=E; echo "$0:$BASH_ARGV0""#,
        0,
        "B:BASH_ARGV0='B'\nCD\nCD:E\n",
    );
    check("readonly BASH_ARGV0=v; echo ${BASH_ARGV0@a}", 0, "r\n");
}

#[test]
fn b2_03_argv0_arrays_prefix_bindings_and_aliases() {
    check(
        r#"BASH_ARGV0[0]=v; echo "$BASH_ARGV0"; echo "$0:${BASH_ARGV0[*]}""#,
        0,
        "v\nflash-sh:v\n",
    );
    check(
        r#"BASH_ARGV0=real; f(){ echo "$0:$BASH_ARGV0"; }; BASH_ARGV0=tmp f; f"#,
        0,
        "real:tmp\nreal:real\n",
    );
    check(
        r#"declare -n r=BASH_ARGV0; r=10; ((r++)); echo "$0:$BASH_ARGV0:$r""#,
        0,
        "11:11:11\n",
    );
}

#[test]
fn b2_07_global_declarations_follow_global_namerefs() {
    check(
        r#"x=old; new=keep; declare -n r=x; declare -g r=new; r=after; echo "$x:$new""#,
        0,
        "after:keep\n",
    );
    check(
        r#"x=10; declare -n g=x r=g; f(){ local x=30; declare -g r=5; echo "$x:$r"; }
f; echo "$x:$r""#,
        0,
        "30:30\n5:5\n",
    );
    check(
        r#"a=([2]=10 [5]=20); declare -n g='a[2]' r=g
declare -g r=9; echo "${a[2]}:${a[5]}:${a[0]-X}""#,
        0,
        "9:20:X\n",
    );
}

#[test]
fn b2_08_subscripted_declaration_detaches_the_reference() {
    check(
        "a=(old); declare -n r=a; declare -g 'r[0]=new' 2>/dev/null; echo $a",
        0,
        "old\n",
    );
    check_err(
        "a=(old); declare -n r=a; declare 'r[2]=new'; declare -p r a",
        0,
        "declare -a r=([2]=\"new\")\ndeclare -a a=([0]=\"old\")\n",
        "flash-sh: line 1: warning: r: removing nameref attribute\n",
    );
}

#[test]
fn b2_09_local_declaration_allocates_the_referent() {
    check(
        r#"x=1; f(){ local -n r=x; declare -i r; r=2; }; f; echo "$x""#,
        0,
        "1\n",
    );
    check(
        "x=1; f(){ local -n r=x; declare -i r; r=2+3; echo $x:$r; }; f; echo $x",
        0,
        "5:5\n1\n",
    );
}

#[test]
fn b2_10_global_alias_stays_dynamic_across_a_local_alias() {
    check(
        r#"x=G; declare -n r=g
f(){ local -n g=x; h; }
h(){ local x=L; r=Z; echo "$x"; }
f; echo "$x""#,
        0,
        "Z\nG\n",
    );
    check(
        r#"x=10; declare -n r=g; f(){ local -n g=x; h; }
h(){ local x=30; ((r++)); r+=5; echo "$x:$r"; }; f; echo "$x""#,
        0,
        "315:315\n10\n",
    );
    check(
        r#"outer(){ local x=outer; local -n r=x; inner; echo "$x"; }
inner(){ local x=inner; r=changed; echo "$x"; }; outer"#,
        0,
        "inner\nchanged\n",
    );
}

#[test]
fn b2_11_process_substitutions_keep_errexit() {
    check(r#"set -e; read x < <(false; echo ok); echo "$x""#, 1, "");
    check("set -e; : > >(false; echo unexpected); wait $!", 1, "");
    check(r#"set -e; x=$(false; echo ok); echo "$x""#, 0, "ok\n");
}

#[test]
fn b2_12_groups_preserve_the_complete_pipeline_status() {
    check(r#"{ true | false; }; echo "${PIPESTATUS[*]}""#, 0, "0 1\n");
    check(
        r#"if true; then true | false; fi; echo "$?:${PIPESTATUS[*]}""#,
        0,
        "1:0 1\n",
    );
    check(
        r#"shopt -s lastpipe; set -o pipefail; { false | true; }; echo "$?:${PIPESTATUS[*]}""#,
        0,
        "1:1 0\n",
    );
}

#[test]
fn b2_13_eval_substitution_syntax_errors_are_fatal() {
    check("eval 'x=$(echo | )' 2>/dev/null; echo tail", 127, "");
    check("eval 'echo $(;)' 2>/dev/null || echo recovered", 127, "");
    check("eval 'echo )' 2>/dev/null; echo $?", 0, "2\n");
}

#[test]
fn b2_14_caller_lines_are_restored_for_err_and_return() {
    check("trap 'echo $LINENO' ERR\nf(){ false; }\nf", 1, "3\n");
    check(
        "set -T; trap 'echo $LINENO' RETURN\ng(){ :; }\nf(){ g; }\nf",
        0,
        "2\n3\n",
    );
    check(
        r#"set -ET; h(){ echo "${BASH_LINENO[*]}:${FUNCNAME[*]}"; }
trap h ERR
f(){ (false); }
f"#,
        1,
        "3 4:h f\n3 4:h f\n4:h\n",
    );
}

#[test]
fn b2_15_err_reports_the_failing_command_without_errtrace() {
    check(
        r#"trap 'echo "$BASH_COMMAND"' ERR; f(){ false; }; f"#,
        1,
        "false\n",
    );
    check(
        r#"trap 'echo "$BASH_COMMAND"' ERR; f(){ g; }; g(){ return 5; }; f"#,
        5,
        "return 5\n",
    );
}

#[test]
fn b2_16_self_signal_observes_kill_status() {
    check("trap 'echo $?' USR2; false; kill -USR2 $$", 0, "0\n");
}

#[test]
fn b2_17_later_failure_does_not_undo_persistent_redirection() {
    let script = r#"{ : {f}>out 8>&9; } 2>/dev/null
{ echo ok >&$f; } 2>/dev/null"#;
    check(script, 0, "");
    check(&format!("{script}\nread v <out; echo \"$v\""), 0, "ok\n");
    check(&format!("shopt -s varredir_close; {script}"), 1, "");
}

#[test]
fn b2_21_compgen_uses_shell_pattern_options() {
    check("shopt -s nocasematch; compgen -W apple -X 'A*'", 1, "");
    check(
        "compgen -W 'foo bar baz' -X '@(bar|foo)'",
        0,
        "foo\nbar\nbaz\n",
    );
    check(
        "shopt -s extglob; compgen -W 'foo bar baz' -X '@(bar|foo)'",
        0,
        "baz\n",
    );
    check("LC_ALL=C; compgen -W 'a é' -X '[[:alpha:]]'", 0, "é\n");
}

#[test]
fn b2_22_compgen_distinguishes_exported_empty_from_unset() {
    check("export R25_ONLY; compgen -e R25_ONLY", 1, "");
    check("export R25_ONLY; compgen -A export R25_ONLY", 1, "");
    check("export R25_ONLY=; compgen -e R25_ONLY", 0, "R25_ONLY\n");
}

#[test]
fn b2_23_compgen_keeps_a_match_per_action() {
    check("export R25_X=1; compgen -e -v R25_X", 0, "R25_X\nR25_X\n");
    check("export R25_X=1; compgen -e -A export R25_X", 0, "R25_X\n");
}

#[test]
fn b2_24_compgen_lists_enabled_and_disabled_builtins() {
    check("enable -n printf; compgen -A disabled prin", 0, "printf\n");
    check("enable -n printf; compgen -A enabled prin", 1, "");
    check(
        "enable -n printf; compgen -b prin; enable printf; compgen -A enabled prin",
        0,
        "printf\nprintf\n",
    );
}

#[test]
fn b2_25_compgen_treats_operators_as_word_data() {
    check("compgen -W 'a&' a", 0, "a&\n");
    check(
        r#"x=value; compgen -W 'a& a;b a|b a<b a>b a(b) #word "a b" $x'"#,
        0,
        "a&\na;b\na|b\na<b\na>b\na(b)\n#word\na b\nvalue\n",
    );
}

#[test]
fn b2_26_declare_function_attributes_are_silent() {
    check("f(){ :; }; declare -Fx f", 0, "");
    check(
        "f(){ :; }; declare -Fx f; declare -Ft f; declare -F",
        0,
        "declare -ftx f\n",
    );
}

#[test]
fn b2_27_debug_entry_uses_the_function_definition_line() {
    check(
        "set -T; trap 'echo $LINENO' DEBUG\nf(){ :; }\nf",
        0,
        "3\n2\n2\n",
    );
    check(
        "set -T; trap 'echo $LINENO' DEBUG\nfunction f\n{\n :\n}\nf",
        0,
        "6\n3\n4\n",
    );
}

#[test]
fn b2_28_debug_traces_err_without_recursing() {
    check(
        "trap 'echo D' DEBUG; trap 'echo E' ERR; false",
        1,
        "D\nD\nD\nE\n",
    );
    check(
        "trap 'echo D:$LINENO' DEBUG; trap 'echo E:$BASH_COMMAND' ERR\nfalse",
        1,
        "D:1\nD:2\nD:2\nE:false\n",
    );
}

#[test]
fn b2_29_return_trap_survives_function_exit() {
    check("f(){ trap 'echo R' RETURN; }; f; . /dev/null", 0, "R\nR\n");
    check(
        "trap 'echo old' RETURN; f(){ trap 'echo new' RETURN; }; f; . /dev/null",
        0,
        "new\nnew\n",
    );
}

#[test]
fn b2_30_outside_loop_context_precedes_numeric_validation() {
    check("f(){ break bad; }; f 2>/dev/null; echo tail", 0, "tail\n");
    for cmd in ["break", "continue"] {
        check_err(
            &format!("{cmd} bad; echo $?"),
            0,
            "0\n",
            &format!(
                "flash-sh: line 1: {cmd}: only meaningful in a `for', `while', or `until' loop\n"
            ),
        );
    }
}
