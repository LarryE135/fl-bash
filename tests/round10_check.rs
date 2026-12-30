//! Check both CLI modes against the one-shot FSC1 protocol without executing the scripts.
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

#[track_caller]
fn check(script: &str, safe: bool) -> String {
    let verdict = if safe { "read-only" } else { "denied" };
    let mut frame = b"FSC1".to_vec();
    frame.push(0);
    frame.extend_from_slice(&(script.len() as u32).to_le_bytes());
    frame.extend_from_slice(script.as_bytes());

    let code = i32::from(!safe);
    let json = run(&["--check=read-only", "--json", "-c", script], &[], code);
    let prefix = format!(r#"{{"mode":"read-only","verdict":"{verdict}","safe":{safe},"#);
    assert!(
        json.starts_with(&prefix) && json.ends_with("}\n"),
        "{script}: {json}"
    );
    assert_eq!(
        run(&["--standby"], &frame, code),
        format!("FSHR{json}"),
        "{script}"
    );

    frame[4] = 1;
    let inspect = run(&["--inspect", "-c", script], &[], 0);
    assert_eq!(
        inspect,
        json.replacen(r#""mode":"read-only""#, r#""mode":"inspect""#, 1),
        "{script}"
    );
    assert_eq!(
        run(&["--standby"], &frame, 0),
        format!("FSHR{inspect}"),
        "{script}"
    );
    json
}

#[test]
fn awk_numbers_end_before_adjacent_builtins() {
    for number in ["0x1", "0Xff", "1e1", "1.5E+23", ".5e-2"] {
        for (expr, reason) in [
            (r#"system("echo hi")"#, "awk system()"),
            (r#"getline x < "f"; print x"#, "awk getline"),
        ] {
            let script = format!("awk 'BEGIN {{ {number}{expr} }}'");
            let json = check(&script, false);
            assert!(json.contains(reason), "{script}: {json}");
        }
    }
    check("awk 'BEGIN { print 0x10 + 1e2, .25E-2, 1.e+3 }'", true);
    // Without a hex digit or exponent digit the letters start an ordinary identifier.
    check(
        "awk 'BEGIN { print 0xgetline, 1egetline, 0x1getline_count, 1e2π }'",
        true,
    );
    check(r#"gawk 'BEGIN { print "0x1system", "1e1getline" }'"#, true);
}

#[test]
fn git_range_diff_options_consume_a_separator_value() {
    for opt in [
        "-I",
        "-O",
        "-G",
        "-S",
        "--ignore-matching-lines",
        "--line-prefix",
        "--src-prefix",
        "--dst-prefix",
        "--anchored",
        "--rotate-to",
        "--skip-to",
        "--word-diff-regex",
        "--ignore-m",
        "--line-p",
        "--src-p",
        "--dst-p",
        "--anch",
        "--rot",
        "--skip-t",
        "--word-diff-r",
    ] {
        let script =
            format!("git range-diff {opt} -- --output=out.patch HEAD~1..HEAD HEAD~1..HEAD");
        let json = check(&script, false);
        assert!(json.contains("--output=out.patch"), "{script}: {json}");
    }
    for opt in [
        "-Ipattern",
        "-Oorder",
        "--line-prefix=--",
        "--word-diff",
        "--word-diff-regex=x",
    ] {
        check(&format!("git range-diff {opt} -- --output=path"), true);
    }
}

#[test]
fn git_diff_helpers_and_output_respect_real_separators() {
    for sub in ["range-diff", "diff", "log", "show"] {
        for flag in ["--output out", "--output=out", "--ext-diff", "--textconv"] {
            check(&format!("git {sub} --line-prefix -- {flag}"), false);
        }
        check(
            &format!("git {sub} --text --line-prefix prefix -- --output=path --textconv"),
            true,
        );
    }
}

#[test]
fn git_cat_file_distinguishes_filters_from_filter_values() {
    for options in [
        "--textc",
        "--batch-all-objects --batch --textc",
        "--fil",
        "--filters",
        "--path -- --filters",
        "--path -- --textconv",
        "--pa -- --textc",
        "--filter -- --filters",
        "--filter=blob:none --textconv",
    ] {
        check(&format!("git cat-file {options} HEAD:file"), false);
    }
    for options in [
        "--filter blob:none",
        "--filter=blob:none",
        "--pa name -- --filters",
        "--path=-- -- --textc",
    ] {
        check(&format!("git cat-file {options}"), true);
    }
}

#[test]
fn git_submodule_requires_a_known_query() {
    for args in [
        "-- foreach echo",
        "-q -- update",
        "foreach echo",
        "-- unknown",
        "--",
    ] {
        check(&format!("git submodule {args}"), false);
    }
    for args in [
        "status",
        "-q status --recursive",
        "summary -- path",
        "status -- foreach",
    ] {
        check(&format!("git submodule {args}"), true);
    }
}

#[test]
fn nl_long_options_take_one_value() {
    for opt in [
        "--body-numbering",
        "--footer-numbering",
        "--header-numbering",
        "--line-increment",
        "--join-blank-lines",
        "--number-format",
        "--number-width",
        "--starting-line-number",
        "--section-delimiter",
        "--number-separator",
    ] {
        check(&format!("nl {opt} -- -o out"), false);
        check(&format!("nl {opt} -o file"), true);
        check(&format!("nl {opt}=-- --output=out"), false);
    }
}

#[test]
fn only_builtin_awk_variants_use_the_awk_checker() {
    for name in ["mawk", "nawk"] {
        check(&format!("{name} 'BEGIN {{ print 1 }}'"), false);
    }
    check("awk '1' && gawk '1' && stat file && rev file && id", true);
}

#[test]
fn colon_is_a_builtin_and_still_checks_arguments_and_redirections() {
    check(":", true);
    check(": ignored && ':'", true);
    for script in ["C:foo", "foo:bar", "./:", ": > out", ": $(echo hi)"] {
        check(script, false);
    }
}
