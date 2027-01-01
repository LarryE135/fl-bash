//! jq 1.7.1 CLI, compiler, and incremental input regressions from round 15.
use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Output, Stdio};
use std::sync::mpsc;
use std::time::Duration;

fn jq(args: &[&str]) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_flash-sh"));
    cmd.env("FLASH_SH_JQ", "builtin")
        .env_remove("FLASH_SH_NO_INPROC")
        .env_remove("FLASH_SH_APPLET")
        .args(["-c", r#"jq "$@""#, "jq"])
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    cmd
}

fn run(args: &[&str], input: &str, code: i32) -> Output {
    let mut child = jq(args).spawn().unwrap();
    if !input.is_empty() {
        if let Err(err) = child.stdin.take().unwrap().write_all(input.as_bytes()) {
            assert_eq!(err.kind(), std::io::ErrorKind::BrokenPipe, "{args:?}: {err}");
        }
    } else {
        drop(child.stdin.take());
    }
    let o = child.wait_with_output().unwrap();
    assert_eq!(o.status.code(), Some(code), "{args:?}: {o:?}");
    o
}

fn check(args: &[&str], input: &str, expected: &str) {
    let o = run(args, input, 0);
    assert!(o.stderr.is_empty(), "{args:?}: {o:?}");
    assert_eq!(String::from_utf8_lossy(&o.stdout), expected, "{args:?}");
}

#[test]
fn omitted_filter_defaults_to_identity() {
    check(&[], "{\"a\":1}\n", "{\n  \"a\": 1\n}\n");
    check(&["-c"], "{\"a\":1}\n", "{\"a\":1}\n");
    check(&["-n"], "", "null\n");
    check(&["-r"], r#""x""#, "x\n");
    check(&["--arg", "x", "1"], "42", "42\n");
    for flag in ["-f", "--from-file", "--arg", "--bogus"] {
        run(&[flag], "", 2);
    }
}

#[test]
fn explicit_empty_program_is_a_compile_error() {
    for args in [
        &["-n", ""][..],
        &[""],
        &["-n", "  \n"],
        &["-n", "# hi"],
        &["-f", "-"],
    ] {
        let o = run(args, "", 3);
        assert!(o.stdout.is_empty());
        assert_eq!(
            o.stderr,
            b"jq: error: Top-level program not given (try \".\")\njq: 1 compile error\n"
        );
    }
    run(&[""], "{\"a\":1}", 3);
}

fn live(args: &[&str], exchanges: &[(&[u8], &[u8])]) {
    let mut child = jq(args).spawn().unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut reader = BufReader::new(child.stdout.take().unwrap());
    let (tx, rx) = mpsc::channel();
    let thread = std::thread::spawn(move || loop {
        let mut line = Vec::new();
        if reader.read_until(b'\n', &mut line).unwrap() == 0 || tx.send(line).is_err() {
            break;
        }
    });
    for &(data, expected) in exchanges {
        stdin.write_all(data).unwrap();
        stdin.flush().unwrap();
        let line = rx.recv_timeout(Duration::from_secs(5));
        if line.as_deref() != Ok(expected) {
            let _ = child.kill();
            let o = child.wait_with_output().unwrap();
            panic!("{args:?} before EOF: got {line:?}, expected {expected:?}, {o:?}");
        }
    }
    drop(stdin);
    let o = child.wait_with_output().unwrap();
    thread.join().unwrap();
    assert!(o.status.success() && o.stderr.is_empty(), "{args:?}: {o:?}");
    assert!(rx.try_recv().is_err());
}

#[test]
fn unbuffered_emits_each_record_before_stdin_closes() {
    live(
        &["--unbuffered", "-c", "."],
        &[
            (b"{\"a\":1}\n", b"{\"a\":1}\n"),
            (b"{\"a\":2}\n", b"{\"a\":2}\n"),
            (b"{\n\"a\": [\"}\\\"\",2]}", b"{\"a\":[\"}\\\"\",2]}\n"),
            (b"12 ", b"12\n"),
            (b"false\n", b"false\n"),
        ],
    );
    live(
        &["--unbuffered", "-rc", ".a"],
        &[(b"{\"a\":1}\n", b"1\n"), (b"{\"a\":2}\n", b"2\n")],
    );
    live(
        &["--unbuffered", "-Rr", "."],
        &[(b"one\n", b"one\n"), (b"\n", b"\n")],
    );
    live(
        &["--unbuffered", "-c", "[.,input]"],
        &[(b"1 2\n", b"[1,2]\n"), (b"3\n4\n", b"[3,4]\n")],
    );
}

#[test]
fn unbuffered_handles_chunks_and_trailing_records() {
    let text = format!("\"{}é{}\"", "a".repeat(8187), "b".repeat(12000));
    check(
        &["--unbuffered", "-c"],
        &format!("\u{feff}{text}[]{{}}42"),
        &format!("{text}\n[]\n{{}}\n42\n"),
    );
    check(&["--unbuffered", "-Rr"], "x\nend", "x\nend\n");
    check(&["--unbuffered", "-c", ".,."], "1 2", "1\n1\n2\n2\n");
    assert_eq!(
        run(&["--unbuffered", "-e", "."], "true false", 1).stdout,
        b"true\nfalse\n"
    );
}

#[test]
fn nul_framing_survives_join_output_in_both_orders() {
    for flag in ["-j", "--join-output"] {
        check(&["-n", "--raw-output0", flag, r#""a",1"#], "", "a\x001\0");
        check(&["-n", flag, "--raw-output0", r#""a",1"#], "", "a\x001\0");
    }
    check(&["-n", "--raw-output0", "-j", "-r", r#""a""#], "", "a\0");
}

#[test]
fn ascii_output_quotes_raw_strings() {
    for (flag, delim) in [("-r", "\n"), ("-j", ""), ("--raw-output0", "\0")] {
        check(
            &["-na", flag, r#""héllo","hello""#],
            "",
            &format!("\"h\\u00e9llo\"{delim}\"hello\"{delim}"),
        );
    }
    check(&["-n", "-r", "-a", r#""héllo""#], "", "\"h\\u00e9llo\"\n");
    check(&["-n", "-ra", r#""héllo""#], "", "héllo\n");
    check(&["-nar", r#""😀""#], "", "\"\\ud83d\\ude00\"\n");
    check(
        &["-na", "--raw-output0", r#""\u0000""#],
        "",
        "\"\\u0000\"\0",
    );
}

#[test]
fn last_layout_option_wins() {
    check(
        &["-nc", "--indent", "4", "{a:1}"],
        "",
        "{\n    \"a\": 1\n}\n",
    );
    check(&["-nc", "--tab", "{a:1}"], "", "{\n\t\"a\": 1\n}\n");
    check(&["-n", "--indent", "4", "-c", "{a:1}"], "", "{\"a\":1}\n");
    check(&["-n", "--tab", "-c", "{a:1}"], "", "{\"a\":1}\n");
}

#[test]
fn null_input_exposes_one_slurped_value() {
    check(&["-snc", "[inputs]"], "1 2 3", "[[1,2,3]]\n");
    for f in ["input", "inputs"] {
        check(&["-snc", f], "1 2 3", "[1,2,3]\n");
    }
    check(&["-snc", "[inputs]"], "", "[[]]\n");
    check(&["-Rsnc", "[inputs]"], "a\nb\n", "[\"a\\nb\\n\"]\n");
    check(&["-sc", "[inputs]"], "1 2 3", "[]\n");
    check(&["-nc", "[inputs]"], "1 2 3", "[1,2,3]\n");
    check(&["-snc", "."], "invalid", "null\n");
}

#[test]
fn unbound_references_fail_before_evaluation() {
    for filter in [
        "$nope",
        "if false then $nope else 1 end",
        "try $nope catch 1",
        "[range(3) | $nope]",
        "(1 as $nope | .), $nope",
        "label $nope | $nope",
        "reduce .[] as $nope ($nope; .)",
        "empty | {$nope}",
        r#""\($nope)""#,
        "def f($nope): $nope; $nope",
        ". as {($nope): $y} | $y",
    ] {
        let o = run(&["-n", filter], "", 3);
        assert!(o.stdout.is_empty());
        assert!(
            String::from_utf8_lossy(&o.stderr).contains("$nope is not defined"),
            "{filter}: {o:?}"
        );
    }
}

#[test]
fn bindings_are_lexical_and_cover_patterns_labels_and_parameters() {
    check(&["-nc", "def f($x; $y): $x + $y; f(2; 3)"], "", "5\n");
    check(
        &[
            "-nc",
            "--arg",
            "k",
            "b",
            "{a:1,b:2} as {a:$x, ($k):$y} | [$x,$y]",
        ],
        "",
        "[1,2]\n",
    );
    check(&["-nc", "7 as $x ?// $y | [$x,$y]"], "", "[7,null]\n");
    check(&["-nc", "[1,2] as [$a,$b] | [$a,$b]"], "", "[1,2]\n");
    check(
        &["-nc", "[foreach (1,2) as $x (0; .+$x; [$x,.])]"],
        "",
        "[[1,1],[2,3]]\n",
    );
    check(&["-nc", "[label $out | 1, break $out, 2]"], "", "[1]\n");
    check(
        &["-nc", "[$ARGS.positional, ($ENV|type),\n$__loc__.line]"],
        "",
        "[[],\"object\",2]\n",
    );
    check(
        &["-nc", "--slurpfile", "v", "/dev/stdin", "$v"],
        "1 2",
        "[1,2]\n",
    );
    check(
        &["-nc", "--rawfile", "v", "/dev/stdin", "$v"],
        "xyz",
        "\"xyz\"\n",
    );
}

#[test]
fn error_locations_follow_the_current_record_and_slurp() {
    let input = "{\"a\":1}\n{\"a\":\"s\"}\n{\"a\":3}\n";
    for flags in [&["-c", ".a + 1"][..], &["--unbuffered", "-c", ".a + 1"]] {
        let o = run(flags, input, 0);
        assert_eq!(o.stdout, b"2\n4\n");
        assert!(
            String::from_utf8_lossy(&o.stderr).contains("at <stdin>:2"),
            "{o:?}"
        );
    }
    let o = run(&["-sc", ".[].a + 1"], "{\"a\":1}\n{\"a\":\"s\"}\n", 5);
    assert_eq!(o.stdout, b"2\n");
    assert!(
        String::from_utf8_lossy(&o.stderr).contains("at <stdin>:2"),
        "{o:?}"
    );
    let name = "tests/jq/edge_cases.json";
    let lines = include_str!("jq/edge_cases.json").matches('\n').count();
    for flag in ["-c", "-sc"] {
        let o = run(&[flag, r#"error("named")"#, name], "", 5);
        assert_eq!(
            String::from_utf8_lossy(&o.stderr),
            format!("jq: error (at {name}:{lines}): named\n")
        );
    }
    let o = run(&["-sc", "map(.a) | add"], input, 5);
    assert!(
        String::from_utf8_lossy(&o.stderr).contains("at <stdin>:3"),
        "{o:?}"
    );
}

#[test]
fn parse_diagnostics_include_category_line_and_column() {
    for (input, diagnostic) in [
        ("tru", "Invalid literal at EOF at line 1, column 3"),
        ("{\"a\":}", "Unmatched '}' at line 1, column 6"),
        ("{", "Unfinished JSON term at EOF at line 1, column 1"),
        (
            "{\n\"a\": 1,\n\"b\": }\n",
            "Unmatched '}' at line 3, column 6",
        ),
        ("{\"a\":1}\n{\"a\":]\n", "Unmatched ']' at line 2, column 6"),
    ] {
        for flags in [
            &["."][..],
            &["-e", ".a"],
            &["-s", "length"],
            &["--unbuffered", "."],
        ] {
            let o = run(flags, input, 5);
            assert_eq!(
                String::from_utf8_lossy(&o.stderr),
                format!("jq: parse error: {diagnostic}\n"),
                "{flags:?} {input}"
            );
        }
    }
}

#[test]
fn json_arguments_strip_a_leading_bom() {
    check(
        &["-nc", "--argjson", "x", "\u{feff}{\"a\":1}", "$x"],
        "",
        "{\"a\":1}\n",
    );
    check(
        &["-nc", "--jsonargs", "$ARGS.positional", "1", "\u{feff}[2]"],
        "",
        "[1,[2]]\n",
    );
}

#[test]
fn binding_captures_an_expression_and_extends_across_the_body() {
    run(&["-nc", "try 2 as $x | $x + 1 catch 0"], "", 3);
    run(&["-nc", "1 == 2 as $x | $x-1"], "", 5);
    for (filter, expected) in [
        ("[1 + 2 as $x | $x * 10]", "[30]"),
        ("10 - 2 as $x | $x * 3", "24"),
        ("[1, 2 as $x | $x * 10]", "[1,20]"),
        ("2 * 3 as $x | $x + 1", "7"),
        ("[1, 2 as $x | $x, $x+1]", "[1,2,3]"),
        ("((1 + 2) as $x | $x * 10)", "30"),
        ("1 as $x | $x * 10", "10"),
        ("if true then 2 as $x | $x+1 else 0 end", "3"),
        ("false or 2 as $x | $x > 1", "false"),
    ] {
        check(&["-nc", filter], "", &format!("{expected}\n"));
    }
}

#[test]
fn strftime_covers_week_boundaries_and_windows_time_formats() {
    let f = r#"gmtime | strftime("%V %G %U %W %C %D %R %r")"#;
    check(
        &["-r", f],
        "0 1560000000",
        "01 1970 00 00 19 01/01/70 00:00 0:00:00\n23 2019 22 22 20 06/08/19 13:20 13:20:00\n",
    );
    check(
        &["-r", r#"strftime("%G-%V %g %U %W")"#],
        "1609459200 1577664000",
        "2020-53 20 00 00\n2020-01 20 52 52\n",
    );
    check(
        &["-nr", r#"0 | strftime("%h%t%k%n%l")"#],
        "",
        "Jan\t 0\n12\n",
    );
}

#[test]
fn halt_error_terminates_json_but_preserves_raw_messages() {
    for (v, stderr) in [
        ("{a:1}", "{\"a\":1}\n"),
        ("[1,2]", "[1,2]\n"),
        ("42", "42\n"),
        ("true", "true\n"),
        ("false", "false\n"),
        (r#""oops""#, "oops"),
        ("null", ""),
    ] {
        for (op, code) in [("halt_error", 5), ("halt_error(7)", 7)] {
            let o = run(&["-nc", &format!("{v}|{op}")], "", code);
            assert!(o.stdout.is_empty());
            assert_eq!(o.stderr, stderr.as_bytes(), "{v}");
        }
    }
}
