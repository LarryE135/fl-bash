//! Round 26 regressions for the built-in jq, with and without in-process applets.
use std::io::{ErrorKind, Write};
use std::process::{Command, Stdio};

#[track_caller]
fn run(script: &str, args: &[&str], data: &str, code: i32, stdout: &str, stderr: &str) {
    for child in [false, true] {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_flash-sh"));
        cmd.env("FLASH_SH_JQ", "builtin")
            .env_remove("FLASH_SH_NO_INPROC")
            .env_remove("FLASH_SH_APPLET")
            .env_remove("BASH_ENV")
            .args(["-c", script, "jq"])
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if child {
            cmd.env("FLASH_SH_NO_INPROC", "1");
        }
        let mut proc = cmd.spawn().unwrap();
        if let Err(e) = proc.stdin.take().unwrap().write_all(data.as_bytes()) {
            assert_eq!(e.kind(), ErrorKind::BrokenPipe, "{cmd:?}: {e}");
        }
        let result = proc.wait_with_output().unwrap();
        assert_eq!(result.status.code(), Some(code), "{cmd:?}: {result:?}");
        assert_eq!(String::from_utf8_lossy(&result.stdout), stdout, "{cmd:?}");
        assert_eq!(String::from_utf8_lossy(&result.stderr), stderr, "{cmd:?}");
    }
}

#[track_caller]
fn check(args: &[&str], data: &str, stdout: &str) {
    run(r#"jq "$@""#, args, data, 0, stdout, "");
}

#[track_caller]
fn filter(program: &str, stdout: &str) {
    check(&["-nc", program], "", stdout);
}

#[test]
fn definitions_and_builtin_overloads_have_distinct_arities() {
    filter("def f: 1; f", "1\n");
    filter(
        "def f: 1; def f(g): f,g; def f($x;$y):$x+$y; [f,f(2),f(3;4)]",
        "[1,1,2,7]\n",
    );
    filter(
        "def length:42; def range:9; [length,range,range(2)]",
        "[42,9,0,1]\n",
    );
    filter("def f:1; def g:f; def f:2; [f,g]", "[2,1]\n");
}

#[test]
fn filter_parameters_are_lazy_and_see_the_current_input() {
    filter("def f(g): [., g]; 2 | f(. + 1)", "[2,3]\n");
    filter("def twice(g): g|g; 2|twice(.+1)", "4\n");
    filter(r#"def f(g;unused): g; f((1,2);error("unused"))"#, "1\n2\n");
    check(
        &["-nc", "def f(g;$x): [$x,$x,g,g]; f(input;input)"],
        "1\n2\n3\n",
        "[1,1,2,3]\n",
    );
    filter(
        "def f(g;$x): [$x,(10|x),g,(20|g)]; 2|f(.+1;.+2)",
        "[4,12,3,21]\n",
    );
    filter(
        "def f($x;$y): [$x,$y]; f((1,2);(3,4))",
        "[1,3]\n[1,4]\n[2,3]\n[2,4]\n",
    );
}

#[test]
fn nested_definitions_capture_variables_and_callers_filters() {
    filter("1 as $x | def f: $x; 2 as $x | [f,$x]", "[1,2]\n");
    filter(
        "def outer(g): def inner: g; 10 as $x|inner; 3 as $x|outer($x)",
        "3\n",
    );
    filter("def f(g): [g,(def g:3;g),g]; f(1)", "[1,3,1]\n");
    filter("def f(g;$x): def h: g+$x; 7|h; 2|f(.+1;.+2)", "12\n");
    filter(r#"def f: 1; "\(f) \(def g:2;g)""#, "\"1 2\"\n");
    check(
        &[
            "--arg",
            "x",
            "outer",
            "-nc",
            r#"def f: $x; "inner" as $x | [f,$x]"#,
        ],
        "",
        "[\"outer\",\"inner\"]\n",
    );
}

#[test]
fn closures_preserve_paths_for_selection_and_assignment() {
    filter(
        r#"def f(g): g; def h: .x; {x:2}|[path(f(h)),(f(h)+=3)]"#,
        "[[\"x\"],{\"x\":5}]\n",
    );
    filter(r#"[1,2]|(def pick(g):g;pick(.[1]))=9"#, "[1,9]\n");
}

#[test]
fn recursive_definitions_and_forwarded_filters() {
    filter(
        "def fib($n):if $n<=1 then $n else fib($n-1)+fib($n-2) end;fib(10)",
        "55\n",
    );
    filter(
        "def fib(n):if n<=1 then n else fib(n-1)+fib(n-2) end;fib(9)",
        "34\n",
    );
    filter("def f(g): g; [1+f((1,2)), 10+f((3,4))]", "[2,3,13,14]\n");
    filter(
        "def down: if .<=0 then . else ., (.-1|down) end; 3|[down]",
        "[3,2,1,0]\n",
    );
    filter(
        "def f(g):if .>0 then g,(.-1|f(g)) else empty end; 3|[f(.+10)]",
        "[13,12,11]\n",
    );
    filter(
        "def fact($n): def step: $n*fact($n-1); if $n<2 then 1 else step end; fact(6)",
        "720\n",
    );
}

#[test]
fn recursive_closures_stop_at_the_evaluation_depth_limit() {
    for program in [
        "def f:f;f",
        "def f(g): f(g); f(.)",
        "def f: def g:f; g; path(f)",
    ] {
        run(r#"jq "$@""#, &["-nc", program], "", 5, "",
            "jq: error (at <unknown>): filter nested too deeply when evaluated (more than 512 levels)\n");
    }
}

#[test]
fn stream_paths_and_close_events_include_empty_containers_and_duplicate_keys() {
    check(&["-c", "--stream", "."], "[1]\n", "[[0],1]\n[[0]]\n");
    check(
        &["-c", "--stream", "."],
        "{\"x\":[true,{},[]],\"y\":{\"z\":null}}\n",
        concat!(
            "[[\"x\",0],true]\n[[\"x\",1],{}]\n[[\"x\",2],[]]\n[[\"x\",2]]\n",
            "[[\"y\",\"z\"],null]\n[[\"y\",\"z\"]]\n[[\"y\"]]\n"
        ),
    );
    check(
        &["-c", "--stream", "."],
        "{\"a\":1,\"a\":2}\n",
        "[[\"a\"],1]\n[[\"a\"],2]\n[[\"a\"]]\n",
    );
    check(
        &["-sc", "--stream", "."],
        "true null {} [] \"a\" 3\n",
        "[[[],true],[[],null],[[],{}],[[],[]],[[],\"a\"],[[],3]]\n",
    );
}

#[test]
fn fromstream_and_truncate_stream_share_the_lazy_cursor() {
    let data = "[{\"id\":1},2,[],[3,4],{\"id\":5}]\n";
    check(&["-nc", "--stream", "fromstream(inputs)"], data, data);
    check(
        &["-nc", "--stream", "fromstream(1|truncate_stream(inputs))"],
        data,
        "{\"id\":1}\n[3,4]\n{\"id\":5}\n",
    );
    check(
        &["-nc", "--stream", "fromstream(inputs)"],
        "[] {} 1\n[null]\n",
        "[]\n{}\n1\n[null]\n",
    );
    check(
        &["-nc", "--stream", "limit(1;inputs)"],
        "[1,bad]\n",
        "[[0],1]\n",
    );
    check(
        &["-nc", "--stream", "[input,input,inputs]"],
        "[1]\n2\n",
        "[[[0],1],[[0]],[[],2]]\n",
    );
}

#[test]
fn stream_errors_report_partial_results_path_and_coordinates() {
    check(
        &["-c", "--stream-errors", "."],
        r#""\uX12A""#,
        "[\"Invalid characters in \\\\uXXXX escape at line 1, column 8\",[]]\n",
    );
    check(
        &["-c", "--stream-errors", "."],
        r#""\ud800""#,
        "[\"Invalid \\\\uXXXX\\\\uXXXX surrogate pair escape at line 1, column 8\",[]]\n",
    );
    run(r#"jq "$@""#, &["-nc","--stream-errors","fromstream(inputs)"], "[1,]\n", 5, "",
        "jq: error (at <stdin>:1): array ([\"x\"]) and string (\"Expected another array e...\") cannot be added\n");
    run(
        r#"jq "$@""#,
        &["-c", "--stream", "."],
        "[1,]\n",
        5,
        "[[0],1]\n",
        "jq: parse error: Expected another array element at line 1, column 4\n",
    );
    check(&["-c","--stream-errors","."], "{\"a\":[1,]}\n{\"x\":2}\n",
        "[[\"a\",0],1]\n[\"Expected another array element at line 1, column 9\",[\"a\",1]]\n[[\"x\"],2]\n[[\"x\"]]\n");
    check(
        &["-c", "--stream-errors", "."],
        "{\"a\":invalid}\n3\n",
        "[\"Invalid numeric literal at line 1, column 13\",[\"a\"]]\n[[],3]\n",
    );
    check(
        &["-c", "--stream-errors", "."],
        "{\"x\":[true,\n",
        "[[\"x\",0],true]\n[\"Unfinished JSON term at EOF at line 2, column 0\",[\"x\",1]]\n",
    );
    check(
        &["-c", "--stream-errors", "."],
        "bad\n[2]\n",
        "[\"Invalid numeric literal at line 2, column 0\",[]]\n[[0],2]\n[[0]]\n",
    );
}

#[test]
fn sequence_framing_and_raw_strings() {
    check(
        &["-c", "--seq", "."],
        "ignored\x1e[1]\n\x1e{\"x\":2}\n",
        "\x1e[1]\n\x1e{\"x\":2}\n",
    );
    check(&["-nc", "--seq", "1,2"], "", "\x1e1\n\x1e2\n");
    check(&["-rc", "--seq", "."], "\x1e\"a\"\n\x1e2\n", "a\n\x1e2\n");
    check(&["-Rsc", "--seq", "."], "foo\n", "\x1e\"foo\\n\"\n");
    check(
        &["-c", "--seq", "--stream", "."],
        "\x1e[1]\n\x1e{}\n",
        "\x1e[[0],1]\n\x1e[[0]]\n\x1e[[],{}]\n",
    );
}

#[test]
fn sequence_resynchronizes_and_keeps_slurped_values() {
    run(r#"jq "$@""#, &["-c","--seq","."],
        "junk\x1e{\"a\":1}\n\x1e[2,\x1e[3]\n\x1ebad\n\x1e4\n\x1e5", 0,
        "\x1e{\"a\":1}\n\x1e[3]\n\x1e4\n",
        concat!("jq: ignoring parse error: Truncated value at line 2, column 5\n",
            "jq: ignoring parse error: Invalid numeric literal at line 4, column 0 (need RS to resync)\n",
            "jq: ignoring parse error: Potentially truncated top-level numeric value at EOF at line 5, column 2\n"));
    run(r#"jq "$@""#, &["-sc","--seq","."], "\x1e1\n\x1e[1,]\n\x1e2\n", 0, "\x1e[1,2]\n",
        "jq: ignoring parse error: Expected another array element at line 2, column 5 (need RS to resync)\n");
    check(&["-c","--seq","--stream-errors","."], "\x1e[0,]\n\x1e1\n",
        "\x1e[[0],0]\n\x1e[\"Expected another array element at line 1, column 5 (need RS to resync)\",[1]]\n\x1e[[],1]\n");
}

#[test]
fn source_metadata_counts_complete_lines_and_updates_after_input() {
    let meta = "[input_filename,input_line_number,.]";
    check(
        &["-c", meta],
        "1 2\n\n{\n\"a\":1\n}\n3",
        "[\"<stdin>\",1,1]\n[\"<stdin>\",1,2]\n[\"<stdin>\",5,{\"a\":1}]\n[\"<stdin>\",5,3]\n",
    );
    check(&["-nc", meta], "1\n", "[null,0,null]\n");
    check(&["-c", meta], "5", "[\"<stdin>\",0,5]\n");
    check(&["-nc","[input_filename,input_line_number,input,input_filename,input_line_number,[inputs|[input_line_number,.]],input_line_number]"],
        "1\n\n2 3\n4", "[null,0,1,\"<stdin>\",1,[[3,2],[3,3],[3,4]],3]\n");
    check(
        &["-c", "[input_line_number,.,input,input_line_number]"],
        "1\n2\n\n3 4\n",
        "[1,1,2,2]\n[4,3,4,4]\n",
    );
    check(
        &[
            "-nc",
            "def next: input|[input_filename,input_line_number,.]; next,next",
        ],
        "4\n5\n",
        "[\"<stdin>\",1,4]\n[\"<stdin>\",2,5]\n",
    );
}

#[test]
fn source_metadata_follows_raw_and_slurp_modes() {
    let meta = "[input_filename,input_line_number,.]";
    check(
        &["-Rc", meta],
        "a\n\nb",
        "[\"<stdin>\",1,\"a\"]\n[\"<stdin>\",2,\"\"]\n[\"<stdin>\",2,\"b\"]\n",
    );
    check(&["-sc", meta], "", "[\"<stdin>\",0,[]]\n");
    check(&["-sc", meta], "1\n2\n\n", "[\"<stdin>\",3,[1,2]]\n");
    check(&["-Rsc", meta], "a\nb", "[\"<stdin>\",1,\"a\\nb\"]\n");
    check(
        &[
            "-nsc",
            "[input_filename,input_line_number,input,input_filename,input_line_number]",
        ],
        "1\n2\n",
        "[null,0,[1,2],\"<stdin>\",2]\n",
    );
    check(
        &["-nRc", "inputs|[input_line_number,.]"],
        "a\nb\n",
        "[1,\"a\"]\n[2,\"b\"]\n",
    );
}

#[test]
fn source_names_preserve_file_operands_and_reset_line_numbers() {
    // Read the same fixture under two spellings to check that the input
    // name comes from argv. Keep the count independent of fixture edits.
    let file = "tests/jq/edge_cases.json";
    let alias = "./tests/jq/edge_cases.json";
    let n = include_bytes!("jq/edge_cases.json")
        .iter()
        .filter(|&&b| b == b'\n')
        .count();
    let meta = "[input_filename,input_line_number]";
    let first = format!("[\"{file}\",{n}]\n");
    let second = format!("[\"{alias}\",{n}]\n");
    check(&["-c", meta, file], "", &first);
    check(
        &["-c", meta, "-", file],
        "1",
        &format!("[\"{file}\",1]\n{first}"),
    );
    for f in [meta, "inputs|[input_filename,input_line_number]"] {
        let flag = if f == meta { "-c" } else { "-nc" };
        check(
            &[flag, f, file, "-", alias],
            "1\n2\n",
            &format!("{first}[\"<stdin>\",1]\n[\"<stdin>\",2]\n{second}"),
        );
    }
    check(&["-sc", meta, file, alias], "", &second);
    check(&["-Rsc", meta, file, alias], "", &second);
    check(&["-nc", meta, file], "", "[null,0]\n");
    check(
        &[
            "-Rc",
            "select(input_line_number==1)|input_filename",
            file,
            alias,
        ],
        "",
        &format!("\"{file}\"\n\"{alias}\"\n"),
    );
}

#[test]
fn stream_line_numbers_correspond_to_separators_and_closes() {
    check(
        &["-c", "--stream", "[input_line_number,.]"],
        "{\n \"a\": [1,\n 2\n ],\n \"b\": []\n}\n",
        "[2,[[\"a\",0],1]]\n[4,[[\"a\",1],2]]\n[4,[[\"a\",1]]]\n[5,[[\"b\"],[]]]\n[6,[[\"b\"]]]\n",
    );
    check(
        &["-nc", "--stream", "inputs|[input_line_number,.]"],
        "[\n1,\n2\n]\n42",
        "[2,[[0],1]]\n[4,[[1],2]]\n[4,[[1]]]\n[4,[[],42]]\n",
    );
    run(
        r#"printf '[1]\n' | jq "$@""#,
        &["-c", "--stream", "[input_filename,input_line_number,.]"],
        "",
        0,
        "[\"<stdin>\",1,[[0],1]]\n[\"<stdin>\",1,[[0]]]\n",
        "",
    );
}

#[test]
fn stream_handles_escaped_strings_and_multiple_read_buffers() {
    let deep = format!("{}1{}", "[".repeat(512), "]".repeat(512));
    check(
        &["-nc", "--stream", "limit(1;inputs)|.[0]|length"],
        &deep,
        "512\n",
    );
    for n in [4088, 8190] {
        check(
            &["-c", "input_line_number"],
            &format!("1 {}2\n", " ".repeat(n)),
            "0\n1\n",
        );
    }
    check(
        &["-c", "input_line_number"],
        &format!("{}{{}}\n", " ".repeat(8190)),
        "1\n",
    );
    let text = format!("{}é{}", "a".repeat(8187), "b".repeat(4100));
    check(
        &["-nc", "--stream", "fromstream(inputs)"],
        &format!("\u{feff}[\"{text}\",\"\\u03bb\\n\"]\n"),
        &format!("[\"{text}\",\"λ\\n\"]\n"),
    );
    check(
        &["-c", "input_line_number"],
        &format!("1 {}2\n", " ".repeat(5000)),
        "0\n1\n",
    );
}

#[test]
fn decimal_length_preserves_literal_significance_in_general_filters() {
    check(&["-c", "length"], "-1.00100\n", "1.00100\n");
    check(
        &["-c", "length"],
        "-1.000000000000000010\n",
        "1.000000000000000010\n",
    );
    let data =
        "1.00000000000000001\n-1.00000000000000001\n0.99999999999999999\n-0.99999999999999999\n";
    for f in [
        "length > 1",
        "if true then length>1 else . end",
        "def f:length; f>1",
    ] {
        check(&["-c", f], data, "true\ntrue\nfalse\nfalse\n");
    }
    check(
        &["-c", "length"],
        data,
        "1.00000000000000001\n1.00000000000000001\n0.99999999999999999\n0.99999999999999999\n",
    );
    filter(
        "[1.00000000000000001,-1.00000000000000001] | map(length>1)",
        "[true,true]\n",
    );
    check(&["-c", "length>0"], "-1e-999\n", "true\n");
}

#[test]
fn decimal_length_preserves_fast_predicates_and_projections() {
    let data = "{\"a\":1.00000000000000001}\n{\"a\":-1.00000000000000001}\n{\"a\":1}\n";
    for f in [
        "select((.a|length)>1)|.a",
        "select((.a|length)==1.00000000000000001)|.a",
        "if true then select((.a|length)>1)|.a else . end",
    ] {
        check(
            &["-rc", f],
            data,
            "1.00000000000000001\n-1.00000000000000001\n",
        );
    }
    check(
        &["-c", ".a|length"],
        data,
        "1.00000000000000001\n1.00000000000000001\n1\n",
    );
    check(
        &["-c", "[.a,(.a|length)]"],
        "{\"a\":-1.00000000000000001}\n",
        "[-1.00000000000000001,1.00000000000000001]\n",
    );
}
