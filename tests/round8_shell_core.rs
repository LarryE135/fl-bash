//! Shell command lookup and pipeline regressions.
use std::process::{Command, Output};

fn run(script: &str, no_inproc: bool) -> Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_flash-sh"));
    cmd.args(["-c", script])
        .env_remove("FLASH_SH_APPLET")
        .env_remove("FLASH_SH_NO_APPLETS")
        .env_remove("FLASH_SH_NO_INPROC");
    if no_inproc {
        cmd.env("FLASH_SH_NO_INPROC", "1");
    }
    cmd.output().unwrap()
}

#[test]
fn disabled_builtin_and_unreachable_applet_both_fail_in_pipeline() {
    // Report PIPESTATUS with the builtin that is still enabled.
    for (producer, report) in [
        ("printf", r#"echo "ps=${PIPESTATUS[*]}""#),
        ("echo", r#"printf 'ps=%s\n' "${PIPESTATUS[*]}""#),
    ] {
        let script =
            format!("enable -n {producer}; PATH=/nonexistent; {producer} hi | cat; {report}");
        for no_inproc in [false, true] {
            let out = run(&script, no_inproc);
            assert!(out.status.success(), "{script}: {out:?}");
            assert_eq!(out.stdout, b"ps=127 127\n", "{script}: {out:?}");
            let err = String::from_utf8(out.stderr).unwrap();
            for name in [producer, "cat"] {
                assert!(err.contains(&format!("{name}: command not found")), "{err}");
            }
        }
    }
}

#[test]
fn applet_lookup_follows_scoped_and_restored_path() {
    let script = r#"
        saved=$PATH
        PATH=/missing-bin cat <<< hidden
        echo "scoped=$?"
        cat <<< original
        PATH=/missing-bin:/another-missing-bin
        command -v cat || echo unavailable
        PATH=/missing-bin:/usr/bin
        printf 'visible\n' | cat
        PATH=$saved
        cat <<< restored
    "#;
    for no_inproc in [false, true] {
        let out = run(script, no_inproc);
        assert!(out.status.success(), "{out:?}");
        assert_eq!(
            out.stdout, b"scoped=127\noriginal\nunavailable\nvisible\nrestored\n",
            "{out:?}"
        );
        assert!(String::from_utf8_lossy(&out.stderr).contains("cat: command not found"));
    }
}
