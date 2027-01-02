//! Round 28 jq 1.8.2 regressions. Exercise both applet dispatch modes.
use std::fs;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const JQ: &str = r#"jq "$@""#;

#[track_caller]
fn run(
    dir: Option<&Path>,
    script: &str,
    args: &[&str],
    data: &str,
    code: i32,
    out: &str,
    err: &str,
) {
    for child in [false, true] {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_flash-sh"));
        cmd.env("FLASH_SH_JQ", "builtin")
            .env_remove("FLASH_SH_APPLET")
            .env_remove("FLASH_SH_NO_INPROC")
            .env_remove("BASH_ENV")
            .env("TZ", "UTC")
            .args(["-c", script, "jq"])
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if child {
            cmd.env("FLASH_SH_NO_INPROC", "1");
        }
        if let Some(path) = dir {
            cmd.current_dir(path);
        }
        let mut proc = cmd.spawn().unwrap();
        if let Err(e) = proc.stdin.take().unwrap().write_all(data.as_bytes()) {
            assert_eq!(e.kind(), ErrorKind::BrokenPipe, "{cmd:?}: {e}");
        }
        let got = proc.wait_with_output().unwrap();
        assert_eq!(got.status.code(), Some(code), "{cmd:?}: {got:?}");
        assert_eq!(String::from_utf8_lossy(&got.stdout), out, "{cmd:?}");
        assert_eq!(String::from_utf8_lossy(&got.stderr), err, "{cmd:?}");
    }
}

#[track_caller]
fn check(args: &[&str], data: &str, out: &str) {
    run(None, JQ, args, data, 0, out, "");
}

#[track_caller]
fn filter(program: &str, out: &str) {
    check(&["-nc", program], "", &format!("{out}\n"));
}

#[test]
fn j01_compact_keys_stay_decimal_on_hash_fallback() {
    let data = "{\"a\":1}\n{\"a\":1.00000000000000001}\n";
    let expected = "[1,1.00000000000000001]\n";
    for program in ["map(.a)|unique", "if true then map(.a)|unique else . end"] {
        check(&["-sc", program], data, expected);
    }
    check(
        &["-sc", "map(.a)|unique"],
        "{\"a\":1.00000000000000001}\n{\"a\":1}\n",
        expected,
    );
    check(
        &["-sc", "unique_by(.a)"],
        data,
        "[{\"a\":1},{\"a\":1.00000000000000001}]\n",
    );
    for program in ["map(.a)|unique|length", "unique_by(.a)|length"] {
        check(&["-sc", program], data, "2\n");
    }
    for script in [r#"cat | jq "$@""#, r#"printf '%s\n' "$(jq "$@")""#] {
        run(
            None,
            script,
            &["-sc", "map(.a)|unique"],
            data,
            0,
            expected,
            "",
        );
    }
}

#[test]
fn j02_lazy_scalar_requires_a_valid_delimiter() {
    for program in ["input", "limit(1;inputs)"] {
        run(
            None,
            JQ,
            &["-nc", program],
            "1,",
            5,
            "",
            "jq: error (at <stdin>:0): Expected value before ',' at line 1, column 2\n",
        );
    }
    for (input, msg) in [
        ("1,", "Expected value before ','"),
        ("1:", "Expected string key before ':'"),
        ("1]", "Unmatched ']'"),
        ("1}", "Unmatched '}'"),
    ] {
        run(
            None,
            JQ,
            &["-c", "--unbuffered", "."],
            input,
            5,
            "",
            &format!("jq: parse error: {msg} at line 1, column 2\n"),
        );
    }
    check(&["-nc", "input"], "1 ,", "1\n");
    check(&["-nc", "input"], "\"a\",", "\"a\"\n");
    check(&["-nc", "[inputs]"], "1[]true{}", "[1,[],true,{}]\n");
}

#[test]
fn j03_break_uses_the_label_captured_by_the_function_or_argument() {
    for program in [
        "[label $q|def f:break $q; (label $q|f),4]",
        "def f(g):label $q|g;[label $q|f(break $q),4]",
        "[label $q|def f:break $q; (label $q|path(f)),4]",
    ] {
        filter(program, "[]");
    }
    filter("[label $q|(label $q|1,break $q,2),3]", "[1,3]");
}

#[test]
fn j04_underflow_does_not_erase_decimal_sign_or_magnitude() {
    check(
        &["-c", "[.,(-.),abs,length]"],
        "-1e-999",
        "[-1E-999,1E-999,1E-999,1E-999]\n",
    );
    filter("(-1e-999|length > 0)", "true");
    filter("[-1e-999,0,1e-999]|unique", "[-1E-999,0,1E-999]");
}

#[test]
fn j05_uneven_replacements_share_one_source_offset() {
    filter(
        r#""ab"|[gsub("(?<v>.)";if .v=="a" then empty else "X" end)]"#,
        r#"["X"]"#,
    );
    filter(
        r#""ab"|[gsub("(?<v>.)";if .v=="a" then ("X","Y") else "Z" end)]"#,
        r#"["XZ","Y"]"#,
    );
    filter(
        r#""aba"|[gsub("(?<x>.)";if .x=="a" then "A" else ("B","BB") end)]"#,
        r#"["ABA","BB"]"#,
    );
    filter(
        r#"["1a2b3","1b2a3"]|map([gsub("(?<v>[ab])";if .v=="a" then empty else "X" end)])"#,
        r#"[["2X3"],["1X3"]]"#,
    );
}

#[test]
fn j06_caught_errors_discard_the_rejected_line_suffix() {
    check(
        &["-nc", "[try input catch 0,input]"],
        "[1,] 2\n3\n",
        "[0,3]\n",
    );
    check(
        &["-nc", "[try input catch 0,input]"],
        "1, 2\n3\n",
        "[0,3]\n",
    );
    check(
        &[
            "-nc",
            "[try input catch .,try input catch .,input,input_filename,input_line_number]",
        ],
        "1\n[0,] 9\n3\n",
        "[1,\"Expected another array element at line 2, column 4\",3,\"<stdin>\",3]\n",
    );
}

// J07 conflicts with the locked NaN grouping contract in round8_filters.
#[test]
fn j08_overflowed_decimal_is_inside_parsed_infinity() {
    for program in ["map(.a)|unique", "if true then map(.a)|unique else . end"] {
        check(
            &["-sc", program],
            "{\"a\":1e999}\n{\"a\":Infinity}\n",
            "[1E+999,1.7976931348623157e+308]\n",
        );
    }
    check(
        &["-c", "unique"],
        "[Infinity,1e999,-1e999,-Infinity]",
        "[-1.7976931348623157e+308,-1E+999,1E+999,1.7976931348623157e+308]\n",
    );
    filter("[1e999,infinite]|unique|length", "1");
}

#[test]
fn j09_sequence_depth_uses_the_iterative_stack_and_recovers_at_rs() {
    for (open, close, n) in [("[", "]", 257), ("{\"x\":", "}", 384), ("[", "]", 10000)] {
        let data = format!("\x1e{}1{}\n\x1e[2,3]\n", open.repeat(n), close.repeat(n));
        check(&["-c", "--seq", "length"], &data, "\x1e1\n\x1e2\n");
    }
    // A new RS immediately after the rejected opening bracket gives
    // exactly one diagnostic in both pinned jq builds.
    let rejected = format!("\x1e{}\x1e[2,3]\n", "[".repeat(10001));
    run(None, JQ, &["-c", "--seq", "length"], &rejected, 0, "\x1e2\n",
        "jq: ignoring parse error: Exceeds depth limit for parsing at line 1, column 10002 (need RS to resync)\n");
}

struct Fixtures(PathBuf);

impl Fixtures {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("flash-r28-jq-{}-{name}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let files = Self(dir);
        for (name, data) in [
            ("one.in", "1\n"),
            ("pair.in", "1\n2\n"),
            ("onearr.in", "[1]"),
            ("oops.in", "[1,]\n"),
            ("e.in", ""),
        ] {
            fs::write(files.0.join(name), data).unwrap();
        }
        files
    }

    #[track_caller]
    fn run(&self, args: &[&str], code: i32, out: &str, err: &str) {
        run(Some(&self.0), JQ, args, "", code, out, err);
    }
}

impl Drop for Fixtures {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn j10_open_only_files_requested_by_the_consumer() {
    let files = Fixtures::new("lazy");
    files.run(&["-nc", "input", "one.in", "missing"], 0, "1\n", "");
    files.run(
        &["-n", "if false then input else 1 end", "missing"],
        0,
        "1\n",
        "",
    );
    let err = "jq: error: Could not open file missing: No such file or directory\n";
    files.run(
        &["-sc", "input_filename", "one.in", "missing"],
        2,
        "\"missing\"\n",
        err,
    );
    files.run(&["-c", ".", "missing", "pair.in"], 2, "1\n", err);
    files.run(
        &["-nc", "[inputs]", "missing", "pair.in"],
        2,
        "[1,2]\n",
        err,
    );
}

#[test]
fn j11_queued_stream_close_uses_the_next_source() {
    let files = Fixtures::new("close");
    files.run(
        &[
            "-c",
            "--stream",
            "[input_filename,input_line_number,.]",
            "onearr.in",
            "one.in",
        ],
        0,
        "[\"onearr.in\",0,[[0],1]]\n[\"one.in\",1,[[0]]]\n[\"one.in\",1,[[],1]]\n",
        "",
    );
    files.run(
        &["-c", "--stream", "input_filename", "onearr.in", "e.in"],
        0,
        "\"onearr.in\"\n\"e.in\"\n",
        "",
    );
}

#[test]
fn j12_parser_coordinates_span_files() {
    let files = Fixtures::new("lines");
    files.run(
        &["-nc", "[try inputs catch .]", "one.in", "oops.in"],
        0,
        "[1,\"Expected another array element at line 2, column 4\"]\n",
        "",
    );
    files.run(
        &["-c", "--unbuffered", ".", "one.in", "oops.in"],
        5,
        "1\n",
        "jq: parse error: Expected another array element at line 2, column 4\n",
    );
    files.run(
        &["-nc", "[try inputs catch .]", "onearr.in", "oops.in"],
        0,
        "[[1],\"Expected another array element at line 1, column 7\"]\n",
        "",
    );
}

#[test]
fn j14_binary_output_is_accepted_as_a_short_long_or_clustered_option() {
    check(&["-n", "-b", "."], "", "null\n");
    check(&["-c", "--binary", "."], "1\n", "1\n");
    check(&["-bnr", r#""a\nb""#], "", "a\nb\n");
}

#[test]
fn j15_single_line_end_also_matches_before_the_final_lf() {
    for flags in ["s", "p"] {
        check(
            &["-c", &format!(r#"test("a$";"{flags}")"#)],
            "\"a\"\n\"a\\n\"\n\"a\\nb\\n\"\n",
            "true\ntrue\nfalse\n",
        );
    }
    filter(r#""a\n"|[match("$";"sg").offset]"#, "[1,2]");
    filter(r#""a\n"|test("(?=a)a$";"p")"#, "true");
}

#[test]
fn j16_unicode_classes_and_case_folding_preserve_capture_offsets() {
    filter(r#"["Ä","é","☃","１","!"]|map([test("[[:alpha:]]"),test("[[:alnum:]]"),test("[[:print:]]")])"#,
        "[[true,true,true],[true,true,true],[false,false,true],[false,true,true],[false,false,true]]");
    filter(
        r#"["ß","SS","Straße","ﬃ"]|map([match("ss|ffi";"ig")|[.offset,.length,.string]])"#,
        r#"[[[0,1,"ß"]],[[0,2,"SS"]],[[4,1,"ß"]],[[0,1,"ﬃ"]]]"#,
    );
    filter(
        r#"["☃","\u0301","\u200b","\u0378"," "]|map([test("[[:print:]]"),test("[[:graph:]]"),test("[[:punct:]]")])"#,
        "[[true,true,true],[true,true,false],[true,true,false],[false,false,false],[true,false,false]]",
    );
    filter(r#""ß"|test("ss";"i")"#, "true");
    filter(r#""ss"|test("ß";"i")"#, "true");
    filter(r#""ß"|test("(?i)foo";"i")"#, "false");
}

#[test]
fn j17_suffix_requires_whitespace_and_is_returned_verbatim() {
    filter(
        r#"["1970-01-01 ","1970-01-01 x","1970-01-01x"]|map(try strptime("%F"))"#,
        r#"[[1970,0,1,0,0,0,4,0," "],[1970,0,1,0,0,0,4,0," x"]]"#,
    );
    filter(
        r#"["1970-01-01T00:00:00Z ","1970-01-01T00:00:00Zx"]|map(try fromdateiso8601)"#,
        "[0]",
    );
}

#[test]
fn j18_two_digit_years_wrap_after_68() {
    filter(
        r#""24-02-29"|strptime("%y-%m-%d")"#,
        "[2024,1,29,0,0,0,4,59]",
    );
    filter(
        r#"["68-01-01","69-01-01","00-01-01"]|map(strptime("%y-%m-%d")[0])"#,
        "[2068,1969,2000]",
    );
}

#[test]
fn j19_quoted_ascii_raw_strings_omit_only_their_own_rs() {
    check(
        &["-n", "--seq", "-r", "-a", r#""x",1"#],
        "",
        "\"x\"\n\x1e1\n",
    );
    check(
        &["--raw-output0", "-a", "--seq", "."],
        "\x1e\"é\"\n",
        "\"\\u00e9\"\0",
    );
    check(
        &["--stream", "--seq", "-r", "-a", r#""x""#],
        "\x1e1\n",
        "\"x\"\n",
    );
}

#[test]
fn j21_stream_reuses_the_path_for_an_adjacent_array() {
    for flag in ["--stream", "--stream-errors"] {
        check(
            &["-ce", flag, "."],
            "[[] []]",
            "[[0],[]]\n[[0],[]]\n[[0]]\n",
        );
    }
    check(
        &["-c", "--stream-errors", "."],
        "[[] {}]",
        "[[0],[]]\n[\"Expected a separator between values at line 1, column 5\",[0]]\n",
    );
}

#[test]
fn j22_named_backreferences_and_repeated_group_names() {
    filter(r#""a"|test("(?<a>a)|(?<a>b)")"#, "true");
    filter(r#""aa"|test("(?<a>a)\\k<a>")"#, "true");
    filter(
        r#"["aa","bb","ab","ba"]|map(test("(?:(?<v>a)|(?<v>b))\\k<v>"))"#,
        "[true,true,false,false]",
    );
    filter(
        r#"["aba","abb"]|map(test("(?<a>a)(?<a>b)\\k<a>"))"#,
        "[true,true]",
    );
    filter(
        r#"["a","b"]|map(capture("(?<a>a)|(?<a>b)"))"#,
        r#"[{"a":null},{"a":"b"}]"#,
    );
}

#[test]
fn j23_scan_and_splits_require_string_patterns() {
    for name in ["scan", "splits"] {
        for pattern in [r#"["a","i"]"#, r#"["a"]"#] {
            run(
                None,
                JQ,
                &["-c", &format!("[{name}({pattern})]")],
                "\"ab\"\n",
                5,
                "",
                &format!("jq: error (at <stdin>:1): array ({pattern}) is not a string\n"),
            );
        }
    }
    filter(r#""a"|test(["A","i"])"#, "true");
}

#[test]
fn j24_partial_calendar_fields_follow_the_platform_defaults() {
    filter(
        r#""2024"|strptime("%Y")"#,
        if cfg!(windows) {
            "[2024,0,0,0,0,0,0,367]"
        } else {
            "[2024,0,0,0,0,0,0,-1]"
        },
    );
    filter(
        r#""00:01:02"|strptime("%T")"#,
        if cfg!(windows) {
            "[1900,0,0,0,1,2,6,367]"
        } else {
            "[1900,0,0,0,1,2,8,367]"
        },
    );
    filter(
        r#""2024-03"|strptime("%Y-%m")"#,
        if cfg!(windows) {
            "[2024,2,0,0,0,0,4,367]"
        } else {
            "[2024,2,0,0,0,0,4,59]"
        },
    );
}

#[test]
fn j25_fractional_epoch_uses_the_truncated_civil_second() {
    check(
        &["-c", "[todate,gmtime]"],
        "-0.5\n",
        "[\"1970-01-01T00:00:00Z\",[1970,0,1,0,0,0.5,4,0]]\n",
    );
    check(
        &["-c", "[todate,(gmtime|.[5])]"],
        "-60.25\n",
        "[\"1969-12-31T23:59:00Z\",0.75]\n",
    );
}

#[test]
fn j26_epoch_minus_one_is_a_conversion_error() {
    run(
        None,
        JQ,
        &["-c", "gmtime|mktime"],
        "-1\n",
        5,
        "",
        "jq: error (at <stdin>:1): invalid gmtime representation\n",
    );
    run(
        None,
        JQ,
        &["-c", "fromdateiso8601"],
        "\"1969-12-31T23:59:59Z\"",
        5,
        "",
        "jq: error (at <stdin>:0): invalid gmtime representation\n",
    );
}

#[test]
fn j28_isfinite_excludes_infinity_but_accepts_nan() {
    filter(
        r#"[nan,0,infinite,"x"]|map(isfinite)"#,
        "[true,true,false,false]",
    );
}

#[test]
fn j29_invalid_modifier_reports_the_whole_string() {
    filter(
        r#""aba"|try test("a";"z") catch ."#,
        r#""z is not a valid modifier string""#,
    );
    filter(
        r#""x"|[try test("a";"gzi") catch .,try scan("a";"z") catch .,try splits("a";"z") catch .]"#,
        r#"["gzi is not a valid modifier string","gz is not a valid modifier string","zg is not a valid modifier string"]"#,
    );
}
