//! Wave R13-1B regression tests for the built-in jq evaluator.
use std::process::{Command, Output};

fn shell() -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_flash-sh"));
    cmd.env("FLASH_SH_JQ", "builtin")
        .env_remove("FLASH_SH_NO_INPROC")
        .env_remove("FLASH_SH_APPLET")
        .arg("-c");
    cmd
}

fn run(script: &str, code: i32) -> Output {
    let o = shell().arg(script).output().unwrap();
    assert_eq!(o.status.code(), Some(code), "{script}: {o:?}");
    o
}

fn check(script: &str, want: &str) {
    let o = run(script, 0);
    assert!(o.stderr.is_empty(), "{script}: {o:?}");
    assert_eq!(String::from_utf8_lossy(&o.stdout), want, "{script}");
}

fn jq(filter: &str, want: &str) {
    check(&format!("jq -nc '{filter}'"), &format!("{want}\n"));
}

#[test]
fn reduce_empty_resets_the_accumulator() {
    jq("reduce (1,2) as $x (0; empty)", "null");
    jq(
        "reduce (1,2) as $x (0; if $x == 2 then empty else . + $x end)",
        "null",
    );
    jq("[1,2] | reduce .[] as $x (7; empty)", "null");
    jq("[] | reduce .[] as $x (7; empty)", "7");
    jq(
        "[1,2] | reduce .[] as $x (7; if $x == 1 then empty else . + $x end)",
        "2",
    );
    jq("reduce (1,2) as $x (0; (42, . + $x))", "3");
}

#[test]
fn null_is_catchable_but_silent_when_uncaught() {
    jq(
        r#"[ (try error(null) catch "CAUGHT"), (try error(null) catch .),
        (try (null | error) catch "CAUGHT"), (try error("drop")) ]"#,
        r#"["CAUGHT",null,"CAUGHT"]"#,
    );
    check("jq -nc 'error(null)'", "");
    check("printf 'null' | jq -c 'error'", "");
    check("printf 'null' | jq -nc 'inputs | error'", "");
    let o = run(r#"jq -nc 'error("boom")'"#, 5);
    assert!(String::from_utf8_lossy(&o.stderr).contains("boom"));
}

#[test]
fn getpath_produces_update_and_deletion_paths() {
    jq(
        r#"{"a":{"b":1}} | getpath(["a","b"]) |= . + 10"#,
        r#"{"a":{"b":11}}"#,
    );
    jq(
        r#"{"a":{"b":1}} | path(getpath(["a","b"]))"#,
        r#"["a","b"]"#,
    );
    jq(
        r#"{"a":{"b":1,"c":2}} | del(getpath(["a","b"]))"#,
        r#"{"a":{"c":2}}"#,
    );
    jq(
        r#"{a:[1,2]} | [path(.a | getpath(([0],[1])))]"#,
        r#"[["a",0],["a",1]]"#,
    );
    jq("[1,2,3] | getpath([{start:1,end:3}]) = [4]", "[1,4]");
    run("jq -nc 'path(getpath([true]))'", 5);
}

#[test]
fn regex_assertions_backreferences_and_named_groups() {
    jq(
        r#""abc" | [test("a(?=b)"),test("a(?!b)"),test("(?<=a)b"),test("(?<!a)b"),
        test("(?<!d)b"),test("(?<=b)c$")]"#,
        "[true,false,true,false,true,true]",
    );
    jq(
        r#""éλλ" | match("(?<=é)(?<letter>.)\\1")"#,
        r#"{"offset":1,"length":2,"string":"λλ","captures":[{"offset":1,"length":1,"string":"λ","name":"letter"}]}"#,
    );
    jq(
        r#""aa-22 bb-33" | [capture("(?<k>[a-z])\\1-(?=(?<v>\\d{2}))";"g")]"#,
        r#"[{"k":"a","v":"22"},{"k":"b","v":"33"}]"#,
    );
    jq(r#""abAB" | test("(a)(b)\\1\\2";"i")"#, "true");
    jq(r#""xxy zz" | [scan("(\\w)\\1")]"#, r#"[["x"],["z"]]"#);
    jq(r#""aaa" | [match("(?=a)";"g").offset]"#, "[0,1,2]");
    jq(r#""aaa" | [match("(?=a)";"gn").offset]"#, "[]");
}

#[test]
fn regex_longest_and_oniguruma_flags() {
    jq(
        r#""ab" | [match("a|ab").string, match("a|ab";"l").string]"#,
        r#"["a","ab"]"#,
    );
    jq(
        r#""ab ab" | [match("(?<x>a|ab)";"gl").captures[0].string]"#,
        r#"["ab","ab"]"#,
    );
    jq(
        r#""a\nb"|[test("(?=b)^b$"),test("(?=b)^b$";"s"),test("a.(?=b)";"m"),
        test("^a.(?=b)b$";"p"),test("(?=b)^b";"p"),test("(?=B) B";"ix")]"#,
        "[true,false,true,true,false,true]",
    );
    jq(
        r#""abaa" | [match("(?:a|b)+?(?=a)").string,match("(?:a|b)+?(?=a)";"l").string]"#,
        r#"["ab","aba"]"#,
    );
}

#[test]
fn regex_substitution_and_split_use_the_same_engine() {
    jq(
        r#""a1 a2" | [sub("a(?=1)";"b"),gsub("(?<=a)(?<d>\\d)";"[\(.d)]")]"#,
        r#"["b1 a2","a[1] a[2]"]"#,
    );
    jq(
        r#""ab,cd,ef" | [split(",(?=\\w)";""),[splits("(?<=\\w),")]]"#,
        r#"[["ab","cd","ef"],["ab","cd","ef"]]"#,
    );
    check(
        r#"printf '{"s":"abab"}' | jq -c '.s |= gsub("a(?=b)"; "x")'"#,
        "{\"s\":\"xbxb\"}\n",
    );
}

#[test]
fn regex_fallback_is_bounded_and_rejects_bad_patterns() {
    for filter in [
        r#""a" | test("(?=a")"#,
        r#""a" | test("(a)\\2")"#,
        r#""a" | test(("("*50) + "(?=a)" + (")"*50))"#,
        r#"("a"*40) | test("(?=a)(a|aa)+b")"#,
    ] {
        let o = run(&format!("jq -nc '{filter}'"), 5);
        assert!(
            String::from_utf8_lossy(&o.stderr).contains("Regex failure"),
            "{o:?}"
        );
    }
    jq(r#""abc" | test("(?=a)(?:a?)*b")"#, "true");
}

#[test]
fn input_bytes_span_files_and_stdin() {
    let dir = std::env::temp_dir().join(format!("flash-jq-r13-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for (name, bytes) in [
        ("r1", "a"),
        ("r2", "b\n"),
        ("j1", "{\"a\":"),
        ("j2", "1}"),
        ("prefix", "{\"a\":\""),
        ("suffix", "\"}"),
    ] {
        std::fs::write(dir.join(name), bytes).unwrap();
    }
    // Split a UTF-8 scalar to catch premature lossy decoding.
    std::fs::write(dir.join("u1"), [0xc3]).unwrap();
    std::fs::write(dir.join("u2"), [0xa9, b'\n']).unwrap();
    for (script, code, want) in [
        ("jq -Rc . u1 u2", 0, "\"é\"\n"),
        ("jq -Rnc inputs u1 u2", 0, "\"é\"\n"),
        ("jq -Rc . r1 r2", 0, "\"ab\"\n"),
        ("jq -Rnc '[inputs]' r1 r2", 0, "[\"ab\"]\n"),
        ("jq -Rsc . r1 r2", 0, "\"ab\\n\"\n"),
        ("jq -c . j1 j2", 0, "{\"a\":1}\n"),
        ("jq -sc . j1 j2", 0, "[{\"a\":1}]\n"),
        ("jq -nc inputs j1 j2", 0, "{\"a\":1}\n"),
        ("jq -c .a j1 j2", 0, "1\n"),
        ("jq -sc length j1 j2", 0, "1\n"),
        ("printf hello | jq -c .a prefix - suffix", 0, "\"hello\"\n"),
        ("printf 7 | jq -nc inputs j1 - - suffix 2>/dev/null", 5, ""),
        ("printf 7 | jq -nc inputs j1 - - j2", 0, "{\"a\":71}\n"),
        ("jq -c . j1 missing j2", 2, "{\"a\":1}\n"),
        ("jq -nc inputs missing j1 j2", 2, "{\"a\":1}\n"),
    ] {
        let o = shell().current_dir(&dir).arg(script).output().unwrap();
        assert_eq!(o.status.code(), Some(code), "{script}: {o:?}");
        assert_eq!(String::from_utf8_lossy(&o.stdout), want, "{script}");
        if code == 2 {
            assert!(String::from_utf8_lossy(&o.stderr).contains("missing"));
        } else {
            assert!(o.stderr.is_empty(), "{script}: {o:?}");
        }
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn positional_arg_terminators() {
    for (args, want) in [
        ("--args '$ARGS.positional' -- -x", r#"["-x"]"#),
        ("--jsonargs '$ARGS.positional' -- 1 2", "[1,2]"),
        ("--args -- '$ARGS.positional' a b", r#"["a","b"]"#),
        ("--jsonargs -- '$ARGS.positional' 1 2", "[1,2]"),
        ("--args '$ARGS.positional' -- -- -x", r#"["--","-x"]"#),
    ] {
        check(&format!("jq -nc {args}"), &format!("{want}\n"));
    }
}

#[test]
fn indent_negative_one_uses_tabs() {
    check("jq -n --indent -1 '{a:1}'", "{\n\t\"a\": 1\n}\n");
    check("jq -n --indent 0 '{a:1}'", "{\n\"a\": 1\n}\n");
    for n in [-2, 8] {
        run(&format!("jq -n --indent {n} ."), 2);
    }
}

#[test]
fn unary_minus_and_length_do_not_rewrite_input_literals() {
    jq(
        "[(-0.0),(-0.0|tostring),(1.50|length),(-1.50|length),(-0|length)]",
        r#"[-0,"-0",1.5,1.5,0]"#,
    );
    jq(
        "[-9007199254740993,9007199254740993] | map(length)",
        "[9007199254740993,9007199254740993]",
    );
    check(
        "printf '%s' '-0' | jq -c '[.,-.,length,(-0|length)]'",
        "[-0,0,-0,0]\n",
    );
    check("printf '[-0,0.0,1.0]' | jq -c .", "[-0,0.0,1.0]\n");
    check("printf '[1.50,2.00]' | jq -c 'map(length)'", "[1.5,2]\n");
}

#[test]
fn html_nul_is_escaped() {
    check(r#"jq -rn '"a\u0000b" | @html'"#, "a\\0b\n");
}

#[test]
fn modulo_infinities_and_integer_boundaries() {
    jq(
        "[infinite % infinite, (-infinite) % infinite, 9007199254740993 % infinite]",
        "[0,0,9007199254740993]",
    );
    jq(
        "[infinite % 1, (-infinite) % 1, infinite % 2, 1 % infinite,
        9223372036854775807 % 2, 9007199254740993 % 2]",
        "[0,0,0,1,0,1]",
    );
}

#[test]
fn abs_passes_non_numbers_through() {
    jq(
        r#"["abc",[],{},null,true,false,-3.5,4] | map(abs)"#,
        r#"["abc",[],{},null,true,false,3.5,4]"#,
    );
}

#[test]
fn indices_uses_object_lookup_and_codepoint_offsets() {
    jq(
        r#"[({"a":1} | indices("a")), (null | indices("a")),
        ("aé你éa" | indices("é")), ([1,2,1] | indices(1))]"#,
        "[1,null,[1,3],[0,2]]",
    );
}

#[test]
fn bsearch_uses_lower_bound_and_empty_lengths() {
    jq("[1,1] | bsearch(1)", "0");
    jq(
        "[1,2,3,5,6] | [bsearch(1),bsearch(3),bsearch(4),bsearch(0),bsearch(9)]",
        "[0,2,-4,-1,-6]",
    );
    jq(r#"[{},"",null,[]] | map(bsearch(1))"#, "[-1,-1,-1,-1]");
}

#[test]
fn flatten_iterates_object_values_and_fractional_depths() {
    jq(
        r#"{"a":1,"b":[2,3]} | [flatten, flatten(0)]"#,
        "[[1,2,3],[1,[2,3]]]",
    );
    jq(r#"{"a":{"b":1}} | flatten"#, r#"[{"b":1}]"#);
    jq("[[1,[2]]] | [flatten(0.5),flatten(1.5)]", "[[1,[2]],[1,2]]");
    run("jq -nc '[] | flatten(-0.5)'", 5);
}

#[test]
fn combinations_empty_product_and_empty_factors() {
    jq("[5,null,true,{}] | map(combinations(0))", "[[],[],[],[]]");
    jq(r#"[{},"",null,[]] | map(combinations)"#, "[[],[],[],[]]");
    jq("[[1,2],[]] | [combinations]", "[]");
    jq(
        "[limit(2; [0,1] | combinations(100)) | length]",
        "[100,100]",
    );
}

#[test]
fn transpose_pads_null_rows_and_accepts_objects() {
    jq("[[1,2],null] | transpose", "[[1,null],[2,null]]");
    jq("{a:[1,2],b:[3,4]} | transpose", "[[1,3],[2,4]]");
    jq("{} | transpose", "[]");
}

#[test]
fn reverse_empty_values() {
    jq(
        r#"[null,{},"",[],[1,2]] | map(reverse)"#,
        "[[],[],[],[],[2,1]]",
    );
}

#[test]
fn replacement_streams_are_zipped_by_output_index() {
    jq(r#"["a" | sub("a";empty)]"#, r#"["a"]"#);
    jq(r#"["aa" | gsub("a";("X","Y"))]"#, r#"["XX","YY"]"#);
    jq(r#"["ab" | sub("a";("X","Y"))]"#, r#"["Xb","Yb"]"#);
    jq(
        r#"["ab" | gsub("(?<k>.)";(.k, (.k|ascii_upcase)))]"#,
        r#"["ab","AB"]"#,
    );
}

#[test]
fn nan_formats_as_an_empty_row_field() {
    check("jq -rn '[nan] | @csv, @tsv'", "\n\n");
    check("jq -rn '[1,nan,2] | @csv, @tsv'", "1,,2\n1\t\t2\n");
    check(
        r#"printf '{"a":1,"b":null,"c":2}' | jq -r '[.a,.b,.c] | @csv'"#,
        "1,,2\n",
    );
}

#[test]
fn base64_padding_coercion_and_invalid_utf8() {
    jq(
        r#"["YQ","YQ=","YQ==","aGVsbG8","+/8="] | map(@base64d)"#,
        r#"["a","a","a","hello","��"]"#,
    );
    jq(
        "[null,true] | map(@base64d == (tostring | @base64d))",
        "[true,true]",
    );
    for invalid in ["====", "A===", "YQ==YQ==", "A", "abc!"] {
        run(&format!(r#"jq -nc '"{invalid}" | @base64d'"#), 5);
    }
}

#[test]
fn paths_emits_once_per_truthy_predicate_output() {
    jq("[{a:1} | paths(.,.)]", r#"[["a"],["a"]]"#);
    jq("[[false,1] | paths(.,true,false)]", "[[0],[1],[1]]");
    jq(
        "[limit(2; {a:1} | paths(true,true,error(1)))]",
        r#"[["a"],["a"]]"#,
    );
}

#[test]
fn implode_replaces_invalid_codepoints() {
    jq(
        "[infinite,-infinite,1114112,-1,55296,65] | implode",
        r#""�����A""#,
    );
}

#[test]
fn last_of_empty_stream_yields_null() {
    jq("[[last(empty)],[first(empty)],last(1,2)]", "[[null],[],2]");
}
