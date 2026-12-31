//! Wave R13-3A parser, expansion and pattern matching regressions.
use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

struct Work(PathBuf);

impl Work {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "flash-r13-parser-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn run(&self, script: &str, status: i32) -> Output {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_flash-sh"));
        cmd.current_dir(&self.0).env("LC_ALL", "C.UTF-8");
        for key in [
            "BASH_ENV",
            "FLASH_SH_APPLET",
            "FLASH_SH_ENCODED",
            "FLASH_SH_NO_INPROC",
            "FLASH_SH_TEMP_OVERRIDE",
            "POSIXLY_CORRECT",
            "SHELLOPTS",
            "BASHOPTS",
        ] {
            cmd.env_remove(key);
        }
        let out = cmd.args(["--timeout", "5", "-c", script]).output().unwrap();
        assert_eq!(out.status.code(), Some(status), "{script}: {out:?}");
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
fn stars_after_extglob_do_not_consume_nesting_depth() {
    let w = Work::new();
    for n in [128, 200] {
        let script = format!(
            "shopt -s extglob; s=; p='@(a)'; for ((i=0;i<{n};i++)); do s+='a'; p+='*a'; done; s+='a'; [[ $s == $p ]]"
        );
        let start = Instant::now();
        w.check(&script, "");
        let elapsed = start.elapsed();
        eprintln!("{n} stars including shell startup took {elapsed:?}");
        assert!(
            elapsed < Duration::from_millis(750),
            "{n} stars took {elapsed:?}"
        );
        // All possible placements fail at the last literal.
        w.check(&format!("{script} && ! [[ $s == ${{p}}b ]]"), "");
    }
}

#[test]
fn overlapping_and_variable_width_repetitions() {
    Work::new().check(
        &format!(
            r#"shopt -s extglob
s={}; [[ $s == +(a|bc) ]] && echo plus
[[ $s == *(a|bc) ]] && echo star
s={}; [[ $s == +(a|aa)b ]] || echo miss
[[ ${{s}}b == +(a|aa)b ]] && echo hit"#,
            "abc".repeat(240),
            "a".repeat(500)
        ),
        "plus\nstar\nmiss\nhit\n",
    );
}

#[test]
fn negated_alternatives_distinguish_prefix_ends_and_starts() {
    Work::new().check(
        r#"shopt -s extglob
[[ abc == !(@(ab))c ]] || echo excluded
[[ xbc == !(@(ab))c ]] && echo allowed
[[ aab == *@(ab) ]] && echo later
[[ ab == !(*(a))b ]] || echo repeated
[[ ab == !(!(a))b ]] && echo nested"#,
        "excluded\nallowed\nlater\nrepeated\nnested\n",
    );
}

#[test]
fn backticks_inherit_extglob() {
    let w = Work::new();
    w.check("shopt -s extglob; echo `echo @(a)`", "@(a)\n");
    w.check("(shopt -s extglob; echo `echo @(x)`)", "@(x)\n");
    fs::write(w.0.join("a"), "").unwrap();
    w.check("shopt -s extglob\necho \"`echo @(a|b)`\"", "a\n");
    let out = w.run("shopt -s extglob; echo @(a)", 2);
    assert!(!out.stderr.is_empty());
}

#[test]
fn malformed_heredoc_is_a_command_error_only_when_executed() {
    let w = Work::new();
    for body in ["a ` b", "a $(echo", "a ${x"] {
        let cmd = format!("cat <<EOF\n{body}\nEOF\n");
        let out = w.run(&cmd, 1);
        assert!(out.stdout.is_empty() && !out.stderr.is_empty(), "{out:?}");
        let out = w.run(&format!("{cmd}echo after"), 0);
        assert_eq!(out.stdout, b"after\n");
        assert_eq!(
            String::from_utf8_lossy(&out.stderr)
                .matches("bad substitution")
                .count(),
            1
        );
        w.check(&format!("if false; then {cmd}fi; echo ok"), "ok\n");
        w.check(&format!("cat <<'EOF'\n{body}\nEOF\n"), &format!("{body}\n"));
    }
    w.check(
        "x=ok; cat <<EOF\n$x ${x} $(echo sub) `echo tick` $((1+2))\nEOF\n",
        "ok ok sub tick 3\n",
    );
}

#[test]
fn only_stdin_redirects_read_file_contents_in_substitutions() {
    let w = Work::new();
    fs::write(w.0.join("f.txt"), "contents\n\n").unwrap();
    w.check(
        r#"a=$(<f.txt); b=$(0<f.txt); c=$(3<f.txt); d=$({fd}<f.txt)
echo "$a|$b|${#c}|${#d}|${fd-unset}""#,
        "contents|contents|0|0|unset\n",
    );
}

#[test]
fn unicode_case_operators_preserve_scalar_count() {
    Work::new().check(
        r#"v='straße éİσς'; echo "${v^^}|${v,,}|${v~~}"
v='ßaﬃı'; echo "${v^}|${v~}|${v^^}"
v='İİA'; echo "${v,}|${v~}|${v,,İ}"
LC_ALL=C; v='aİé'; echo "${v^^}|${v,,}""#,
        "STRAßE ÉİΣΣ|straße éiσς|STRAßE ÉiΣΣ\nßaﬃı|ßaﬃı|ßAﬃI\niİA|iİA|iiA\nAİé|aİé\n",
    );
}

#[test]
fn prompt_home_abbreviation_observes_component_boundaries() {
    Work::new().check(
        r#"p='\w|\W'; HOME=/tmp/d; PWD=/tmp/d; echo "${p@P}"
HOME=/tmp/d/; echo "${p@P}"
PWD=/tmp/d/sub/leaf; echo "${p@P}"
PWD=/tmp/different; echo "${p@P}"
HOME=/; PWD=/tmp; echo "${p@P}"
PWD=/; echo "${p@P}"
HOME=; PWD=/tmp/d; echo "${p@P}""#,
        "~|~\n~|~\n~/sub/leaf|leaf\n/tmp/different|different\n/tmp|tmp\n/|/\n/tmp/d|d\n",
    );
}
