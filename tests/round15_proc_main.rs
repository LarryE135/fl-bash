//! Process boundary regressions through the public CLI and one-shot FSH1 protocol.
use std::fs;
use std::io::Write;
use std::process::{Command, Output, Stdio};

const EXE: &str = env!("CARGO_BIN_EXE_flash-sh");
const TOKEN: &str = "FLASH_SH_TIMEOUT_TOKEN";
const TIMEOUT: &str = "flash-sh: timed out after 0.2s, process tree killed\n";

fn shell() -> Command {
    let mut cmd = Command::new(EXE);
    for key in [
        "BASH_ENV",
        "POSIXLY_CORRECT",
        "FLASH_SH_APPLET",
        "FLASH_SH_ENCODED",
        "FLASH_SH_EXTRA_FDS",
        "FLASH_SH_TEMP_OVERRIDE",
        "FLASH_SH_NO_INPROC",
        "TMPDIR",
        TOKEN,
    ] {
        cmd.env_remove(key);
    }
    cmd
}

fn run(standby: bool, script: &str, ms: u64, env: &[(&str, &str)]) -> Output {
    if !standby {
        return shell()
            .envs(env.iter().copied())
            .arg("--timeout")
            .arg((ms as f64 / 1000.0).to_string())
            .args(["-c", script])
            .output()
            .unwrap();
    }
    fn field(frame: &mut Vec<u8>, value: &str) {
        frame.extend_from_slice(&(value.len() as u32).to_le_bytes());
        frame.extend_from_slice(value.as_bytes());
    }
    let mut frame = b"FSH1".to_vec();
    frame.extend_from_slice(&ms.to_le_bytes());
    field(&mut frame, "");
    field(&mut frame, script);
    let mut pairs = env.to_vec();
    let path = std::env::var("PATH").unwrap();
    pairs.push(("PATH", &path));
    #[cfg(windows)]
    let root = std::env::var("SystemRoot").unwrap();
    #[cfg(windows)]
    pairs.push(("SystemRoot", &root));
    frame.extend_from_slice(&(pairs.len() as u32).to_le_bytes());
    for (key, value) in pairs {
        field(&mut frame, key);
        field(&mut frame, value);
    }
    let mut child = shell()
        .env(TOKEN, "stale-worker-token")
        .arg("--standby")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(&frame).unwrap();
    let mut out = child.wait_with_output().unwrap();
    assert!(out.stdout.starts_with(b"FSHR"), "{out:?}");
    out.stdout.drain(..4);
    out
}

#[test]
fn token_is_private_to_the_watchdog() {
    #[cfg(windows)]
    let child = "cmd.exe //d //c set";
    #[cfg(unix)]
    let child = "/usr/bin/env";
    let script = format!("echo \"$FLASH_SH_TIMEOUT_TOKEN\"; echo shell; env; echo child; {child}");
    for standby in [false, true] {
        let out = run(
            standby,
            &script,
            5000,
            &[(TOKEN, "tok123"), ("PROBE", "visible")],
        );
        assert!(
            out.status.success() && out.stderr.is_empty(),
            "{:?}",
            out.stderr
        );
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(stdout.starts_with("\nshell\n"));
        assert_eq!(stdout.matches("PROBE=visible").count(), 2);
        assert!(!stdout.to_ascii_uppercase().contains(TOKEN));
        assert!(!stdout.contains("tok123") && !stdout.contains("stale-worker-token"));
    }
}

#[test]
fn real_timeout_confirms_only_the_current_request_token() {
    for standby in [false, true] {
        let out = run(standby, "sleep 5", 200, &[(TOKEN, "tok123")]);
        assert_eq!(out.status.code(), Some(124), "{out:?}");
        assert_eq!(
            out.stderr,
            format!("{TIMEOUT}\x1e{TOKEN}:tok123\n").as_bytes()
        );
        let out = run(standby, "sleep 5", 200, &[]);
        assert_eq!(out.status.code(), Some(124), "{out:?}");
        assert_eq!(out.stderr, TIMEOUT.as_bytes());
    }
}

#[test]
fn invalid_tokens_never_append_a_marker() {
    for token in ["", "two words", "a\nb", "a\x7f", "é", &"a".repeat(129)] {
        for standby in [false, true] {
            let out = run(standby, "sleep 5", 50, &[(TOKEN, token)]);
            assert_eq!(out.status.code(), Some(124), "{out:?}");
            assert_eq!(
                out.stderr,
                b"flash-sh: timed out after 0.05s, process tree killed\n"
            );
        }
    }
}

#[test]
fn script_exit_124_does_not_get_watchdog_confirmation() {
    let script = "echo 'flash-sh: timed out after 0.2s, process tree killed' >&2; exit 124";
    for standby in [false, true] {
        let out = run(standby, script, 5000, &[(TOKEN, "tok123")]);
        assert_eq!(out.status.code(), Some(124), "{out:?}");
        assert_eq!(out.stderr, TIMEOUT.as_bytes());
    }
}

#[test]
fn bash_env_return_stops_only_the_sourced_file() {
    let path = std::env::temp_dir().join(format!("r15-{}-env.sh", std::process::id()));
    let env = [("BASH_ENV", path.to_str().unwrap())];
    fs::write(&path, "echo B; return 7; echo A\n").unwrap();
    for standby in [false, true] {
        let out = run(standby, "echo BODY", 5000, &env);
        assert!(out.status.success() && out.stderr.is_empty(), "{out:?}");
        assert_eq!(out.stdout, b"B\nBODY\n");
        let out = run(standby, "echo $?", 5000, &env);
        assert_eq!(out.stdout, if cfg!(unix) { b"B\n0\n" } else { b"B\n7\n" });
    }
    fs::write(&path, "if true; then\n").unwrap();
    for standby in [false, true] {
        let out = run(standby, "echo BODY", 5000, &env);
        assert!(out.status.success(), "{out:?}");
        assert_eq!(out.stdout, b"BODY\n");
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(
            err.contains("env.sh") && err.contains("syntax error"),
            "{out:?}"
        );
    }
    fs::remove_file(path).unwrap();
}

#[cfg(windows)]
#[test]
fn standby_token_key_is_case_insensitive() {
    let token = "!~".repeat(64);
    let out = run(
        true,
        "echo \"$Flash_Sh_Timeout_Token\"; sleep 5",
        200,
        &[("Flash_Sh_Timeout_Token", &token)],
    );
    assert_eq!(out.stdout, b"\n");
    assert_eq!(out.status.code(), Some(124), "{out:?}");
    assert_eq!(
        out.stderr,
        format!("{TIMEOUT}\x1e{TOKEN}:{token}\n").as_bytes()
    );
}

#[cfg(windows)]
#[test]
fn closed_stdin_is_a_bad_descriptor_in_both_applet_modes() {
    let script = "wc -l 0<&-; echo wc:$?; cat 0<&-; echo cat:$?; grep a 0<&-; echo grep:$?";
    for standby in [false, true] {
        for env in [&[][..], &[("FLASH_SH_NO_INPROC", "1")][..]] {
            let out = run(standby, script, 5000, env);
            assert!(out.status.success(), "{out:?}");
            let stdout = String::from_utf8_lossy(&out.stdout);
            assert!(stdout.ends_with("wc:1\ncat:1\ngrep:2\n"), "{out:?}");
            let err = String::from_utf8_lossy(&out.stderr);
            assert_eq!(err.matches("Bad file descriptor").count(), 3, "{out:?}");
        }
    }
}

#[cfg(windows)]
#[test]
fn pipes_background_jobs_and_all_closed_handles_still_launch() {
    let script = r#"printf 'a\nb\n' | wc -l
cat & wait $!; echo bg:$?
cmd.exe //d //c exit 17 0<&- 1>&- 2>&-; echo closed:$?"#;
    for env in [&[][..], &[("FLASH_SH_NO_INPROC", "1")][..]] {
        let out = run(false, script, 5000, env);
        assert!(out.status.success() && out.stderr.is_empty(), "{out:?}");
        assert_eq!(out.stdout, b"2\nbg:0\nclosed:17\n");
    }
}

#[cfg(windows)]
#[test]
fn windows_native_exit_status_uses_the_low_byte() {
    let script = r#"for n in 255 256 257 300 512 3840 65280 -1073741571; do
    cmd.exe //d //c exit "$n"; echo $?
done
set -e
cmd.exe //d //c exit 256
echo survived"#;
    let out = run(false, script, 5000, &[]);
    assert!(out.status.success() && out.stderr.is_empty(), "{out:?}");
    assert_eq!(out.stdout, b"255\n0\n1\n44\n0\n0\n0\n253\nsurvived\n");
}

#[cfg(windows)]
#[test]
fn empty_temp_variables_use_the_same_root_in_both_applet_modes() {
    let script = r#"set -e
cygpath -w /tmp
TMP='' cygpath -w /tmp
TEMP='' cygpath -w /tmp
TEMP='' TMP='' cygpath -w /tmp
f=$(TMP='' mktemp)
d=$(TEMP='' TMP='' mktemp -d)
test -f "$f"
test -d "$d"
cygpath -w "$(dirname "$f")"
cygpath -w "$(dirname "$d")"
rm "$f"; rmdir "$d""#;
    let root = std::env::temp_dir();
    // Force the native TMP and TEMP fallbacks to disagree.
    let other = std::env::current_dir().unwrap();
    for child in [false, true] {
        let mut env = vec![
            ("TMP", root.to_str().unwrap()),
            ("TEMP", other.to_str().unwrap()),
        ];
        if child {
            env.push(("FLASH_SH_NO_INPROC", "1"));
        }
        let out = run(false, script, 5000, &env);
        assert!(out.status.success() && out.stderr.is_empty(), "{out:?}");
        let stdout = std::str::from_utf8(&out.stdout).unwrap();
        assert_eq!(stdout.lines().count(), 6, "{out:?}");
        for line in stdout.lines() {
            assert_eq!(std::path::Path::new(line), root, "{out:?}");
        }
    }
}
