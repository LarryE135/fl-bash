//! Regression tests using the public CLI and standby wire protocol.
use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};

const EXE: &str = env!("CARGO_BIN_EXE_flash-sh");

struct Work(PathBuf);

impl Work {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "flash-3a-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn shell(&self) -> Command {
        let mut cmd = Command::new(EXE);
        cmd.current_dir(&self.0);
        for k in [
            "BASH_ENV",
            "POSIXLY_CORRECT",
            "FLASH_SH_APPLET",
            "FLASH_SH_ENCODED",
            "FLASH_SH_NO_INPROC",
            "FLASH_SH_EXTRA_FDS",
            "TMPDIR",
        ] {
            cmd.env_remove(k);
        }
        cmd
    }

    fn run(&self, script: &str) -> Output {
        self.shell()
            .args(["--timeout", "10", "-c", script])
            .output()
            .unwrap()
    }

    fn check(&self, script: &str, expected: &[u8]) {
        let out = self.run(script);
        assert!(out.status.success() && out.stderr.is_empty(), "{out:?}");
        assert_eq!(out.stdout, expected);
    }

    fn standby(&self, cwd: &str, env: &[(&str, &str)]) -> Output {
        fn field(frame: &mut Vec<u8>, s: &str) {
            frame.extend_from_slice(&(s.len() as u32).to_le_bytes());
            frame.extend_from_slice(s.as_bytes());
        }
        let mut frame = b"FSH1".to_vec();
        frame.extend_from_slice(&0u64.to_le_bytes());
        field(&mut frame, cwd);
        field(&mut frame, "echo ran:$TMPDIR");
        frame.extend_from_slice(&(env.len() as u32).to_le_bytes());
        for (k, v) in env {
            field(&mut frame, k);
            field(&mut frame, v);
        }
        let mut child = self
            .shell()
            .arg("--standby")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(&frame).unwrap();
        child.wait_with_output().unwrap()
    }
}

impl Drop for Work {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn hashall_is_not_help() {
    let w = Work::new();
    let out = w.shell().args(["-h", "-c", "echo RAN"]).output().unwrap();
    assert!(out.status.success(), "{out:?}");
    assert_eq!(out.stdout, b"RAN\n");
    let out = w.shell().arg("--help").output().unwrap();
    assert!(out.status.success() && String::from_utf8_lossy(&out.stdout).contains("usage:"));
}

#[test]
fn script_directory_is_not_executable() {
    let out = Work::new().shell().arg(".").output().unwrap();
    assert_eq!(out.status.code(), Some(126));
    assert!(String::from_utf8_lossy(&out.stderr).contains(".: Is a directory"));
}

#[test]
fn startup_expands_parameters_and_tilde_and_recovers_from_syntax_errors() {
    let w = Work::new();
    fs::write(w.0.join("start up"), "v=ready\nif then\n").unwrap();
    for name in ["$HOOK/start up", "${HOOK}/start up", "~/start up"] {
        let out = w
            .shell()
            .env("HOME", &w.0)
            .env("HOOK", &w.0)
            .env("BASH_ENV", name)
            .args(["-c", "echo $?:$v"])
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        assert_eq!(out.stdout, b"2:ready\n", "{out:?}");
        assert!(
            String::from_utf8_lossy(&out.stderr).contains("syntax error"),
            "{out:?}"
        );
    }
    fs::write(w.0.join("start up"), "exit 2\n").unwrap();
    let out = w
        .shell()
        .env("BASH_ENV", "start up")
        .args(["-c", "echo BAD"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(out.stdout.is_empty());
}

#[test]
fn standby_rejects_nul_in_cwd_or_environment_before_execution() {
    let w = Work::new();
    for (cwd, key, value) in [
        (".\0suffix", "K", "v"),
        (".", "K\0x", "v"),
        (".", "K", "v\0x"),
    ] {
        let out = w.standby(cwd, &[(key, value)]);
        assert_eq!(out.status.code(), Some(2), "{out:?}");
        assert_eq!(out.stdout, b"FSHR");
    }
}

#[cfg(windows)]
#[test]
fn standby_normalizes_lowercase_tmpdir() {
    let out = Work::new().standby(".", &[("tmpdir", "scratch")]);
    assert!(out.status.success(), "{out:?}");
    assert_eq!(out.stdout, b"FSHRran:scratch\n");
}

#[test]
fn watchdog_marker_follows_child_stderr() {
    let w = Work::new();
    let out = w
        .shell()
        .args([
            "--timeout",
            "0.4",
            "-c",
            "bash -c 'while :; do echo child-stderr >&2; done'",
        ])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(124));
    assert!(out.stderr.starts_with(b"child-stderr\n"));
    assert!(
        out.stderr
            .ends_with(b"flash-sh: timed out after 0.4s, process tree killed\n"),
        "tail: {:?}",
        String::from_utf8_lossy(&out.stderr[out.stderr.len().saturating_sub(120)..])
    );
}

#[cfg(windows)]
#[test]
fn long_application_and_current_directory() {
    let w = Work::new();
    let deep =
        w.0.join("abcdefghij".repeat(10))
            .join("long folder ".repeat(8) + "b")
            .join("c".repeat(100));
    assert!(deep.as_os_str().len() > 270);
    fs::create_dir_all(&deep).unwrap();
    fs::copy(EXE, deep.join("probe.exe")).unwrap();
    fs::write(deep.join("sentinel"), "correct cwd\n").unwrap();
    for external in [false, true] {
        for script in [
            r#""$DEEP/probe.exe" -c 'echo launched'"#,
            r#"cd "$DEEP" && ./probe.exe -c 'cat sentinel'"#,
        ] {
            let mut cmd = w.shell();
            if external {
                cmd.env("FLASH_SH_NO_INPROC", "1");
            }
            let out = cmd
                .env("DEEP", &deep)
                .args(["-c", script])
                .output()
                .unwrap();
            assert!(
                out.status.success() && out.stderr.is_empty(),
                "{script} {external}: {out:?}"
            );
            assert_eq!(
                out.stdout,
                if script.starts_with("cd") {
                    &b"correct cwd\n"[..]
                } else {
                    b"launched\n"
                }
            );
        }
    }
}

#[test]
fn deep_arithmetic_in_background_jobs() {
    let w = Work::new();
    for (op, valid) in [
        ("0,", true),
        ("x=", false),
        ("0?1:", false),
        ("1?", false),
        ("1**", false),
    ] {
        let suffix = if op == "1?" {
            ":0".repeat(15000)
        } else {
            String::new()
        };
        let src = format!(
            "{{ echo $(({}7{})); }} &\nwait $!\n",
            op.repeat(15000),
            suffix
        );
        fs::write(w.0.join("deep.sh"), src).unwrap();
        let out = w
            .shell()
            .args(["--timeout", "10", "deep.sh"])
            .output()
            .unwrap();
        assert!(
            matches!(out.status.code(), Some(0..=2)),
            "{op}: {:?}",
            out.status
        );
        if valid {
            assert_eq!(out.stdout, b"7\n");
        } else {
            assert!(
                String::from_utf8_lossy(&out.stderr).contains("recursion level exceeded"),
                "{op}: {:?}",
                out.status
            );
        }
    }
}

#[test]
fn long_condition_chains_preserve_background_short_circuit_order() {
    let w = Work::new();
    let script = format!(
        "{{ [[ {} ok ]] && echo and; [[ {} ok ]] && echo or; }} &\nwait $!\n",
        "a == a && ".repeat(8000),
        "a == b || ".repeat(8000)
    );
    fs::write(w.0.join("cond.sh"), script).unwrap();
    let out = w
        .shell()
        .args(["--timeout", "10", "cond.sh"])
        .output()
        .unwrap();
    assert!(out.status.success() && out.stderr.is_empty(), "{out:?}");
    assert_eq!(out.stdout, b"and\nor\n");
}

#[test]
fn declarations_expand_braces_but_bare_and_quoted_assignments_do_not() {
    Work::new().check(
        r#"x={a,b}; export y={c,d}; declare z={e,f}; declare -a a=(one two)
f() { local k={g,h}; echo "$k"; }; f
export q='{i,j}'; echo "$x $y $z $q ${a[1]}""#,
        b"h\n{a,b} d f {i,j} two\n",
    );
}

#[test]
fn brace_alternatives_expand_leading_tildes() {
    Work::new().check(r#"HOME=/myhome; echo {~,~/sub} {~/a,~/b}; for v in {~,~+}; do [[ $v == "$PWD" ]] && echo cwd; done
echo x{~,~+} '{~,~/sub}'"#, b"/myhome /myhome/sub /myhome/a /myhome/b\ncwd\nx~ x~+ {~,~/sub}\n");
}

#[test]
fn ansi_control_question_mark_and_double_backslash() {
    Work::new().check(r"printf '%s' $'\c?x\c\\y'", b"\x7fx\x1cy");
}

#[test]
fn heredoc_dollar_delimiters_do_not_quote_the_body() {
    Work::new().check(
        "v=value\ncat <<$EOF\n$v $(echo $LINENO)\n$(echo $LINENO)\n$EOF\ncat <<'$EOF'\n$v\n$EOF\n",
        b"value 2\n2\n$v\n",
    );
}

#[test]
fn command_substitution_warns_and_collects_pending_heredoc() {
    let out = Work::new().run("echo \"$(cat <<EOF)\"\nbody\nEOF\n");
    assert!(out.status.success(), "{out:?}");
    assert_eq!(out.stdout, b"body\n");
    assert!(String::from_utf8_lossy(&out.stderr)
        .contains("command substitution: 1 unterminated here-document"));
}

#[cfg(unix)]
#[test]
fn timeout_resets_the_managed_signal_only_in_the_child() {
    let w = Work::new();
    w.check("trap '' TERM; timeout --preserve-status 0.15 /bin/sleep 1.2; echo $?; /bin/sh -c 'kill -TERM $$; echo kept'", b"143\nkept\n");
    w.check(
        "timeout --preserve-status 0.1 /bin/sh -c 'trap \"\" TERM; sleep 0.25; exit 7'; echo $?",
        b"7\n",
    );
}

#[cfg(target_os = "linux")]
#[test]
fn timeout_foreground_preserves_process_group() {
    let w = Work::new();
    let out = w.run("timeout --foreground 2 /bin/sh -c 'cut -d \" \" -f5 /proc/$$/stat'; timeout 2 /bin/sh -c 'cut -d \" \" -f5 /proc/$$/stat'");
    assert!(out.status.success(), "{out:?}");
    let groups: Vec<i32> = String::from_utf8_lossy(&out.stdout)
        .split_whitespace()
        .map(|s| s.parse().unwrap())
        .collect();
    assert_eq!(groups.len(), 2);
    assert_eq!(groups[0], unsafe { libc::getpgrp() });
    assert_ne!(groups[1], groups[0]);
}

#[cfg(unix)]
#[test]
fn fatal_and_inherited_ignored_signals() {
    use std::os::unix::process::{CommandExt, ExitStatusExt};
    let w = Work::new();
    for script in [
        "echo before; /bin/sh -c 'kill -TERM $PPID; sleep 1'",
        "while :; do :; done",
    ] {
        let mut child = w
            .shell()
            .args(["--timeout", "4", "-c", script])
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        if script.starts_with("while") {
            std::thread::sleep(std::time::Duration::from_millis(100));
            unsafe {
                libc::kill(child.id() as i32, libc::SIGTERM);
            }
        }
        assert_eq!(child.wait().unwrap().signal(), Some(libc::SIGTERM));
    }
    let mut cmd = w.shell();
    unsafe {
        cmd.pre_exec(|| {
            libc::signal(libc::SIGTERM, libc::SIG_IGN);
            Ok(())
        });
    }
    let out = cmd
        .args(["-c", "/bin/sh -c 'kill -TERM $PPID'; echo alive"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    assert_eq!(out.stdout, b"alive\n");
}

#[cfg(target_os = "linux")]
#[test]
fn private_descriptors_stay_out_of_user_range() {
    let w = Work::new();
    w.check(
        "for n in 3 4 5 6 7 8 9; do if [[ -e /proc/self/fd/$n ]]; then echo leaked:$n; fi; done; echo done",
        b"done\n",
    );
}
