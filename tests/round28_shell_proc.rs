//! Round 27 shell and process regressions in both CLI dispatch modes.
use std::fs;
use std::path::Path;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

fn both(
    script: &str,
    deadline: &str,
    status: i32,
    stdout: &str,
    stderr: &str,
    setup: impl Fn(&Path),
) {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    for external in [false, true] {
        let dir = std::env::temp_dir().join(format!(
            "flash-r28-shell-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&dir).unwrap();
        setup(&dir);
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_flash-sh"));
        for key in [
            "FLASH_SH_NO_INPROC",
            "BASH_ENV",
            "BASHOPTS",
            "SHELLOPTS",
            "POSIXLY_CORRECT",
            "B2_X",
            "B2_Y",
        ] {
            cmd.env_remove(key);
        }
        if external {
            cmd.env("FLASH_SH_NO_INPROC", "1");
        }
        let out = cmd
            .current_dir(&dir)
            .env("LC_ALL", "C.UTF-8")
            .env("FLASH_SH_SELF_SH", "1")
            .args(["--timeout", deadline, "-c", script, "flash-sh"])
            .output()
            .unwrap();
        let tail = dir.join("tailmark").exists();
        fs::remove_dir_all(&dir).unwrap();
        let context = format!("external={external} {script}\n{out:?}");
        assert!(!tail, "command ran after timeout: {context}");
        assert_eq!(out.status.code(), Some(status), "{context}");
        assert_eq!(out.stdout, stdout.as_bytes(), "{context}");
        assert_eq!(out.stderr, stderr.as_bytes(), "{context}");
    }
}

fn check(script: &str, status: i32, stdout: &str) {
    both(script, "10", status, stdout, "", |_| {});
}

#[cfg(unix)]
#[test]
fn b2_01_worker_timeout_reaches_nested_self_shells() {
    both(
        r#"bash -c 'bash -c "sleep .6; echo survived"; :'"#,
        "0.18",
        124,
        "",
        "flash-sh: timed out after 0.18s, process tree killed\n",
        |_| {},
    );
}

#[test]
fn b2_04_global_reference_writes_visible_indexed_array() {
    check(
        r#"x=(1); declare -n r=x
f(){ local x=(2); declare -g r=9; echo "$x"; declare -g r+=7; echo "$x"; }
f; declare -p x r"#,
        0,
        "9\n97\ndeclare -a x=([0]=\"1\")\ndeclare -n r=\"x\"\n",
    );
    check(
        r#"x=1; declare -n r=x; f(){ local x=2; declare -ga r=(3); echo "$x"; }; f; echo "$x""#,
        0,
        "3\n1\n",
    );
    check(
        r#"x=1; declare -n r=x; f(){ local x=(2); declare -g r=3; echo "$x"; }; f; echo "$x""#,
        0,
        "2\n3\n",
    );
}

#[test]
fn b2_05_local_declaration_stops_at_outer_alias() {
    check(
        r#"x=1; declare -n r=x; f(){ local -n s=r; declare -i s; echo "$x"; }; f"#,
        0,
        "1\n",
    );
    check(
        r#"x=(1); declare -n r=x
f(){ local x=(2); g; echo "$x"; }
g(){ local -n s=r; declare -i s=2+3 2>/dev/null; echo "$?"; }
f; echo "$x""#,
        0,
        "1\n2\n1\n",
    );
}

#[test]
fn b2_06_element_declarations_distinguish_local_and_global() {
    check(
        r#"x=(1); f(){ local -n r='x[0]'; declare -i r=2+3; echo "$x:$r"; r+=2; echo "$x:$r"; }; f; echo "$x""#,
        0,
        "1:5\n1:7\n1\n",
    );
    check(
        "x=(1); declare -n r='x[0]'; declare -i r=2+3; declare -p x r",
        0,
        "declare -ai x=([0]=\"5\")\ndeclare -n r=\"x[0]\"\n",
    );
    check(
        r#"x=(1); declare -n r='x[0]'; declare -gi r; echo "${x@a}""#,
        0,
        "ai\n",
    );
    check(
        "x=(1); declare -n r='x[0]'; readonly r 2>/dev/null; declare -p x r",
        0,
        "declare -a x=([0]=\"1\")\ndeclare -n r=\"x[0]\"\n",
    );
}

#[test]
fn b2_10_25_circular_declare_and_unset() {
    check(
        r#"declare -n r=s s=r; declare -g r=X 2>/dev/null; echo "$?"; declare -p r s
unset r 2>/dev/null; echo "$?"; [[ -R r ]]; echo "$?"; declare -p s"#,
        0,
        "0\ndeclare -n r=\"s\"\ndeclare -n s=\"r\"\n0\n1\ndeclare -n s=\"r\"\n",
    );
}

#[test]
fn b2_11_break_replaces_condition_pipeline() {
    check(
        r#"while false | true; do break; done; echo "${PIPESTATUS[*]}"
set -o pipefail; shopt -s lastpipe
until false | true; do break; done; echo "${PIPESTATUS[*]}""#,
        0,
        "0\n0\n",
    );
}

#[test]
fn b2_12_early_reader_breaks_both_large_writers() {
    both(
        r#"set -o pipefail; cat payload | cat | head -c1 >/dev/null; echo "$?:${PIPESTATUS[*]}""#,
        "10",
        0,
        "141:141 141 0\n",
        "",
        |dir| fs::write(dir.join("payload"), b"1234567890\n".repeat(102_401)).unwrap(),
    );
}

#[cfg(unix)]
#[test]
fn b2_13_watchdog_blocks_the_next_builtin_and_redirect() {
    for script in [
        "sleep .45; echo tail",
        "sleep .45; echo tail >tailmark; echo tail",
    ] {
        both(
            script,
            "0.1",
            124,
            "",
            "flash-sh: timed out after 0.1s, process tree killed\n",
            |_| {},
        );
    }
}

#[test]
fn b2_14_nameref_sets_seconds_clock() {
    check(
        r#"declare -n r=SECONDS; r=42; echo "$r:$SECONDS""#,
        0,
        "42:42\n",
    );
}

#[test]
fn b2_15_redirection_worker_has_its_own_errexit_context() {
    check(
        r#"set -e; if read x < <(false; echo OK); then echo "$x"; fi"#,
        0,
        "",
    );
}

#[test]
fn b2_16_guarded_eval_substitution_is_fatal() {
    check("set -e; eval 'echo $(;)' 2>/dev/null || echo ok", 127, "");
    check("set -e; eval 'echo $(;)' 2>/dev/null", 2, "");
}

#[test]
fn b2_17_function_definition_preserves_pipeline() {
    check(
        r#"false | true; f(){ :; }; echo "$?:${PIPESTATUS[*]}""#,
        0,
        "0:1 0\n",
    );
}

#[test]
fn b2_18_compound_err_observes_prior_pipeline() {
    for command in ["((0))", "[[ 1 == 2 ]]"] {
        let script =
            r#"trap 'echo "$?:${PIPESTATUS[*]}"' ERR; false | true; CMD; echo "${PIPESTATUS[*]}""#;
        check(&script.replace("CMD", command), 0, "1:1 0\n1\n");
    }
}

#[test]
fn b2_19_parent_err_reports_last_pipeline_line() {
    check("trap 'echo \"$LINENO\"' ERR\ntrue | false", 1, "2\n");
}

#[test]
fn b2_20_parent_err_identifies_subshell() {
    check(
        r#"trap 'echo "$BASH_COMMAND"' ERR; (false)"#,
        1,
        "( false )\n",
    );
}

#[test]
fn b2_21_eval_and_source_restore_caller_context() {
    check(
        r#"trap 'echo "$BASH_COMMAND"' ERR; eval false"#,
        1,
        "false\neval false\n",
    );
    check(
        r#"printf ':\nfalse\n' >b2src; trap 'echo "$BASH_COMMAND"' ERR; . ./b2src"#,
        1,
        "false\n. ./b2src\n",
    );
    check(
        r#"printf ':\nfalse\n' >b2src; trap 'echo "$LINENO"' RETURN; . ./b2src"#,
        1,
        "1\n",
    );
}

#[test]
fn b2_22_substitution_text_in_trap_command() {
    check(
        r#"trap 'echo "$BASH_COMMAND"' ERR; x=$(false); y=$(true; false)"#,
        1,
        "x=$(false)\ny=$(true; false)\n",
    );
}

#[test]
fn b2_23_return_and_self_signal_keep_the_interrupted_command() {
    check(
        r#"set -T; trap 'echo "$BASH_COMMAND"' RETURN; f(){ return 5; }; f"#,
        5,
        "return 5\n",
    );
    for exit in ["", "trap : EXIT;"] {
        let script = format!(r#"trap 'echo "$BASH_COMMAND"' USR1; {exit} kill -USR1 $$"#);
        check(&script, 0, "kill -USR1 $$\n");
    }
}

#[test]
fn b2_24_completion_options_and_actions() {
    check(
        "compgen -W a -o nospace; compgen -A shopt extg; compgen -A setopt pipe; compgen -A signal SIGUS; compgen -A helptopic whi",
        0, "a\nextglob\npipefail\nSIGUSR1\nSIGUSR2\nwhile\n",
    );
    check(
        "mkdir testdir; compgen -W testword -o plusdirs -P pre test; compgen -o dirnames test",
        0,
        "pretestword\ntestdir\ntestdir\n",
    );
    check("compgen -o invalid -W abc 2>/dev/null", 2, "");
}

#[test]
fn b2_30_last_completion_word_list_wins() {
    check("compgen -W a -W b", 0, "b\n");
}

#[test]
fn b2_31_completion_actions_have_fixed_order() {
    check(
        "export B2_Y=2; B2_X=1; compgen -v -e B2_",
        0,
        "B2_Y\nB2_X\nB2_Y\n",
    );
}

#[test]
fn b2_33_timeout_quotes_rejected_signals_and_commands() {
    for (locale, left, right) in [("C.UTF-8", "‘", "’"), ("C", "'", "'")] {
        both(
            &format!("LC_ALL={locale} timeout -s BAD .1 sleep .2"),
            "10", 125, "",
            &format!("timeout: {left}BAD{right}: invalid signal\nTry 'timeout --help' for more information.\n"),
            |_| {},
        );
        both(
            &format!("LC_ALL={locale} timeout --verbose .08 sleep .3"),
            "10",
            124,
            "",
            &format!("timeout: sending signal TERM to command {left}sleep{right}\n"),
            |_| {},
        );
    }
}
