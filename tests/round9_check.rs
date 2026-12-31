//! Static checker regressions. Compare the CLI with one-shot FSC1 over real pipes.
use std::io::Write;
use std::process::{Command, Stdio};

#[track_caller]
fn run(args: &[&str], input: &[u8], code: i32) -> String {
    let mut child = Command::new(env!("CARGO_BIN_EXE_flash-sh"))
        .args(args)
        .env_remove("FLASH_SH_APPLET")
        .env_remove("FLASH_SH_ENCODED")
        .env_remove("FLASH_SH_EXTRA_FDS")
        .env_remove("BASH_ENV")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    if let Err(err) = child.stdin.take().unwrap().write_all(input) {
        assert_eq!(err.kind(), std::io::ErrorKind::BrokenPipe, "{args:?}: {err}");
    }
    let out = child.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(code), "{args:?}: {out:?}");
    String::from_utf8(out.stdout).unwrap()
}

enum Expected {
    Allowed,
    Denied,
    InspectDenied,
}
use Expected::*;

#[track_caller]
fn report(script: &str, expected: Expected) -> String {
    let (flag, mode, name) = match expected {
        Allowed | Denied => ("--check=read-only", 0, "read-only"),
        InspectDenied => ("--inspect", 1, "inspect"),
    };
    let code = i32::from(matches!(expected, Denied));
    let safe = matches!(expected, Allowed);
    let verdict = if safe { "read-only" } else { "denied" };
    let prefix = format!(r#"{{"mode":"{name}","verdict":"{verdict}","safe":{safe},"#);
    let cli = run(&[flag, "--json"], script.as_bytes(), code);
    assert!(
        cli.starts_with(&prefix) && cli.ends_with("}\n"),
        "{script:?}: {cli}"
    );
    let mut frame = b"FSC1".to_vec();
    frame.push(mode);
    frame.extend_from_slice(&(script.len() as u32).to_le_bytes());
    frame.extend_from_slice(script.as_bytes());
    let standby = run(&["--standby"], &frame, code);
    assert_eq!(standby, format!("FSHR{cli}"), "{script:?}");
    cli
}

#[test]
fn awk_slash_after_unicode_identifier_is_division() {
    report("awk 'BEGIN { print 总数 / 2 }'", Allowed);
    for name in ["π", "count总数"] {
        // Treating the two divisions as a regex would skip the intervening call.
        let script = format!(r#"awk 'BEGIN {{ x = {name} / 2; system("echo hi"); y = x / 2 }}'"#);
        let json = report(&script, Denied);
        assert!(json.contains("awk system()"), "{script}: {json}");
    }
}

#[test]
fn sed_control_escape_consumes_the_third_character() {
    // GNU sed recognizes delimiters and line endings before expanding control escapes.
    report(r"sed 's/x/\c/w/'", Denied);
    report(r"sed 's/x/\c\/w dir/out'", Denied);
    for cmd in ['a', 'i', 'c'] {
        report(&format!("sed '{cmd} text\\c\\\nw out'"), Denied);
        report(&format!("sed '{cmd} text\\c\nw out'"), Denied);
    }
}

#[test]
fn sed_expression_boundaries_insert_a_newline() {
    // Only an unconsumed backslash continues the text onto the next -e.
    report(r"sed -e 'a text\' -e 'w out'", Allowed);
    report(r"sed -e 'a text\c\' -e 'w out'", Denied);
    report(r"sed -e '1p' -e 'w out'", Denied);
}

#[test]
fn git_revision_filters_consume_the_separator_as_a_value() {
    for opt in ["--decorate-refs", "--decorate-refs-exclude"] {
        let script = format!("git log {opt} -- --output=out");
        let json = report(&script, Denied);
        assert!(json.contains("--output=out"), "{script}: {json}");
        report(
            &format!("git log {opt} refs/heads/main -- --output=out"),
            Allowed,
        );
    }
}

#[test]
fn git_external_conversions_are_denied() {
    for script in [
        "git diff --textconv",
        "git show --textconv HEAD",
        "git log --textconv",
        "git cat-file --textconv HEAD:file",
        "git cat-file --filters HEAD:file",
    ] {
        let json = report(script, Denied);
        assert!(json.contains("external helpers"), "{script}: {json}");
    }
}

#[test]
fn conditionals_distinguish_plain_names_from_assignments() {
    for script in [
        "[[ 'x=1' -eq 1 ]]",
        "[[ 1 -eq 'x++' ]]",
        "[[ -v 'a[i=1]' ]]",
        "test -v 'a[i=1]'",
        "[ -v 'a[i=1]' ]",
    ] {
        report(script, Denied);
    }
    report(
        "[[ x -eq -1 ]] && [[ +1 -eq y ]] && [[ -v a ]] && test -v a && [ -v a ]",
        Allowed,
    );
}

#[test]
fn inspect_visits_parameter_defaults_indices_and_replacements() {
    for script in [
        r#"echo "${x:-$(cat > out)}""#,
        r#"echo "${a[$(cat > out)]}""#,
        r#"echo "${x//a/$(cat > out)}""#,
    ] {
        let json = report(script, InspectDenied);
        for field in [
            r#""commands":["echo","cat"]"#,
            r#""features":["$","$()",">"]"#,
            r#""redirs":[{"op":">","target":"out","dynamic":false}]"#,
            r#""dynamic":true,"syntax_error":null"#,
        ] {
            assert!(json.contains(field), "{script}: missing {field} in {json}");
        }
    }
}

#[test]
fn read_only_queries_and_option_values() {
    for script in [
        "git branch --contains HEAD",
        "git config list",
        "git config get user.name",
        "sed -l 80 '1p'",
        "sed --version",
        "uniq file +1",
        "nl --number-separator -o file",
        "fold --width 80 file",
        "base64 --wrap 76 file",
    ] {
        report(script, Allowed);
    }
    for opt in ["nl --number-separator", "fold --width", "base64 --wrap"] {
        report(&format!("{opt} -- -o out"), Denied);
    }
}
