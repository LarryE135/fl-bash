//! Round 24. Regressions from the round 23 jq differential audit.
use std::io::{ErrorKind, Write};
use std::process::{Command, Stdio};

#[track_caller]
fn run(script: &str, args: &[&str], stdin: &str, code: i32, expected: &str, diagnostic: &str) {
    for child in [false, true] {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_flash-sh"));
        cmd.env("FLASH_SH_JQ", "builtin")
            .env_remove("FLASH_SH_APPLET")
            .env_remove("FLASH_SH_NO_INPROC")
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
        if let Err(e) = proc.stdin.take().unwrap().write_all(stdin.as_bytes()) {
            assert_eq!(e.kind(), ErrorKind::BrokenPipe, "{cmd:?}: {e}");
        }
        let result = proc.wait_with_output().unwrap();
        assert_eq!(result.status.code(), Some(code), "{cmd:?}: {result:?}");
        assert_eq!(String::from_utf8_lossy(&result.stdout), expected, "{cmd:?}");
        let err = String::from_utf8_lossy(&result.stderr);
        if diagnostic.is_empty() {
            assert!(err.is_empty(), "{cmd:?}: {err}");
        } else {
            assert!(err.contains(diagnostic), "{cmd:?}: {err}");
        }
    }
}

#[track_caller]
fn check(args: &[&str], stdin: &str, expected: &str) {
    run(r#"jq "$@""#, args, stdin, 0, expected, "");
}

#[track_caller]
fn filter(program: &str, expected: &str) {
    check(&["-nc", program], "", &format!("{expected}\n"));
}

#[track_caller]
fn fails(args: &[&str], stdin: &str, code: i32, stdout: &str, err: &str) {
    run(r#"jq "$@""#, args, stdin, code, stdout, err);
}

#[test]
fn f01_unbuffered_pipeline_does_not_parse_unused_records() {
    for (program, expected) in [
        ("input", "1\n"),
        ("limit(1;inputs)", "1\n"),
        ("input,halt", "1\n"),
    ] {
        let args = ["-nc", "--unbuffered", program];
        check(&args, "1\n[1,]\n", expected);
        run(
            r#"printf '1\n[1,]\n' | jq "$@""#,
            &args,
            "",
            0,
            expected,
            "",
        );
    }
    run(
        r#"printf '[1,]\n' | jq "$@""#,
        &["-nc", "--unbuffered", r#"try input catch "bad""#],
        "",
        0,
        "\"bad\"\n",
        "",
    );
}

#[test]
fn f02_numeric_length_retains_exact_digits_in_fast_predicates() {
    let data = "{\"a\":9007199254740993}\n{\"a\":-9007199254740993}\n{\"a\":9007199254740992}\n";
    for pred in [
        ">9007199254740992",
        "==9007199254740993",
        "!=9007199254740992",
    ] {
        let program = format!("select((.a|length){pred})|.a");
        for f in [
            program.clone(),
            format!("if true then ({program}) else . end"),
        ] {
            check(&["-rc", &f], data, "9007199254740993\n-9007199254740993\n");
        }
    }
}

#[test]
fn f03_nonempty_regex_retries_at_the_same_position() {
    for pat in ["a*?", "(?:|a)", "(?=a)a*?"] {
        filter(
            &format!(r#""aa" | [[scan("{pat}";"n")],test("{pat}";"n"),gsub("{pat}";"X";"n")]"#),
            r#"[["a","a"],true,"XX"]"#,
        );
    }
    filter(
        r#""aa"|[match("(?<v>a*?)";"gn") | [.offset,.captures[0].string]]"#,
        r#"[[0,"a"],[1,"a"]]"#,
    );
}

#[test]
fn f04_extended_regex_preserves_class_whitespace() {
    filter(
        r#"" a" | [[scan("[ a]";"x")], gsub("[ a]";"X";"x"), test(" a ";"x")]"#,
        r#"[[" ","a"],"XX",true]"#,
    );
}

#[test]
fn f05_input_is_lazy_and_parse_errors_are_catchable() {
    let bad = "1\n[1,]\n";
    for program in ["input", "limit(1; inputs)", "input,halt"] {
        check(&["-nc", program], bad, "1\n");
    }
    check(&["-nc", "if false then input else 2 end"], bad, "2\n");
    check(&["-nc", "[input,input]"], "1 2 [1,]\n", "[1,2]\n");
    for opts in [&["-nc"][..], &["-nc", "--unbuffered"]] {
        let args = |program: &'static str| {
            let mut args = opts.to_vec();
            args.push(program);
            args
        };
        check(
            &args("[try input catch .,input]"),
            "[1,]\n2\n",
            "[\"Expected another array element at line 1, column 4\",2]\n",
        );
        check(&args(r#"[try inputs catch "bad"]"#), bad, "[1,\"bad\"]\n");
        fails(
            &args("inputs"),
            bad,
            5,
            "1\n",
            "Expected another array element",
        );
    }
    fails(
        &["-c", "if false then inputs else . end"],
        bad,
        5,
        "1\n",
        "parse error",
    );
    check(&["-snc", "try input catch 7"], bad, "7\n");
}

#[test]
fn f06_negative_fractional_end_is_relative_before_rounding() {
    filter(
        r#"[0,1,2,3,4]|[.[1:-0.5],(.[1:-0.5]=[99]),del(.[1:-0.5]),("abcd"|.[-1.5:-0.5])]"#,
        r#"[[1,2,3,4],[0,99],[0],"cd"]"#,
    );
}

#[test]
fn f07_alternatives_retry_body_errors_only() {
    filter(
        r#"[1 as $x ?// $y | if $x then (1,error("x")) else 2 end]"#,
        "[1,2]",
    );
    filter(
        r#"1 as $x ?// $y ?// $z | if $z then [$x,$y,$z] else error("next") end"#,
        "[null,null,1]",
    );
    filter(
        r#"[label $q | 1 as $x ?// $y | if $x then break $q else 9 end]"#,
        "[]",
    );
    filter(
        r#"first(1 as $x ?// $y | if $x then 1 else error("x") end)"#,
        "1",
    );
}

#[test]
fn f08_computed_pattern_keys_see_outer_bindings() {
    filter(
        r#""a" as $x | {a:"b",b:2} as {a:$x,($x):$v} | [$x,$v]"#,
        r#"["b","b"]"#,
    );
    filter(r#""a" as $x | ["b",{a:1,b:2}] as [$x,{($x):$v}] | $v"#, "1");
}

#[test]
fn f09_object_constructor_streams_keys_and_values() {
    filter(r#"first({a:(1,error("x"))})"#, r#"{"a":1}"#);
    filter(r#"[{(empty):error("unreached")}]"#, "[]");
    filter(r#"[try {("a",error("x")):1} catch .]"#, r#"[{"a":1},"x"]"#);
    filter(
        r#"[try {a:(1,2),b:(3,error("x"))} catch .]"#,
        r#"[{"a":1,"b":3},"x"]"#,
    );
    check(
        &["-nc", "[{a:(1,2),b:input}]"],
        "3\n4\n",
        "[{\"a\":1,\"b\":3},{\"a\":2,\"b\":4}]\n",
    );
    check(
        &["-nc", r#"[{("a","b"):input}]"#],
        "3\n4\n",
        "[{\"a\":3},{\"b\":4}]\n",
    );
}

#[test]
fn f10_paths_propagate_through_filters_and_updates() {
    filter(r#"{a:0}|[path((false,null,.a)//.b)]"#, r#"[["a"]]"#);
    filter(
        r#"{a:0,b:1}|[[path((.a,.b)//.c)],del(.a//.b),((.a//.b)|=.+1)]"#,
        r#"[[["a"],["b"]],{"b":1},{"a":1,"b":1}]"#,
    );
    filter(
        r#"def f($k): .[$k]; {b:2}|[path(f("a")//.b),(f("b")=3)]"#,
        r#"[["b"],{"b":3}]"#,
    );
    filter(
        r#"{a:0,b:1}|[path(label $done|.a,break $done,.b)]"#,
        r#"[["a"]]"#,
    );
    filter(
        "[1,null]|[[path(recurse(.[]?))],[path(recurse(.[]?; .!=null))],[path(skip(1;.[]))]]",
        "[[[],[0],[1]],[[],[0]],[[1]]]",
    );
}

#[test]
fn f11_redefinition_resolves_self_calls_and_bounds_recursion() {
    filter(
        "def f($x):99; def f($x): if $x==0 then 7 else f($x-1) end; f(3)",
        "7",
    );
    fails(
        &["-nc", "def f($x):$x; def f($x):f($x+1); f(1)"],
        "",
        5,
        "",
        "nested too deeply",
    );
}

#[test]
fn f12_user_functions_shadow_only_the_same_arity() {
    filter(
        "def range($x):$x; [range(9),range(1;3),range(1;5;2)]",
        "[9,1,2,1,3]",
    );
    filter(
        "def map($x;$y): $x+$y; def first($x;$y):$x; [1,2]|[map(.+1),first(3,4)]",
        "[[2,3],3]",
    );
}

#[test]
fn f13_loop_conditions_and_updates_are_lazy() {
    filter(
        r#"0|[first(while((true,error("x")); .+1)),first(until((true,error("x"));.+1))]"#,
        "[0,0]",
    );
    filter(
        r#"0|[limit(2;while(.<4; (.+1,error("x")))),first(until(.>0; (.+1,error("x"))))]"#,
        "[0,1,1]",
    );
    filter("0 | [until(.>=2; .+1, .+2)]", "[2,3,2]");
    filter("0 | until(.>=2000; .+1)", "2000");
    filter("0 | until(.>=2000; .+=1)", "2000");
}

#[test]
fn f14_join_preserves_rows_and_streams_indices() {
    filter(
        r#"["a"]|[JOIN({a:1};empty),JOIN({a:1};(.,.))]"#,
        r#"[[["a"]],[["a",1,1]]]"#,
    );
    filter(
        r#"[JOIN(({a:1},{a:2});"a";.),JOIN(empty;"a";.)]"#,
        r#"[["a",1],["a",2]]"#,
    );
    filter(
        r#"["a","b"]|[JOIN({a:1,b:2};.[];(.,.);.)]"#,
        r#"[["a",1,1],["b",2,2]]"#,
    );
    fails(
        &["-nc", r#"JOIN({"1":2};1;.)"#],
        "",
        5,
        "",
        "Cannot index object with number",
    );
}

#[test]
fn f15_positional_modes_continue_parsing_options() {
    check(
        &[
            "--args",
            "-nc",
            "$ARGS",
            "a",
            "--arg",
            "k",
            "v",
            "--jsonargs",
            "2",
            "--args",
            "b",
            "--",
            "-n",
        ],
        "",
        "{\"positional\":[\"a\",2,\"b\",\"-n\"],\"named\":{\"k\":\"v\"}}\n",
    );
    check(
        &["-nc", "--jsonargs", "--argjson", "k", "1", "$ARGS", "false"],
        "",
        "{\"positional\":[false],\"named\":{\"k\":1}}\n",
    );
    fails(
        &["-nc", "--args", "$ARGS", "--unknown"],
        "",
        2,
        "",
        "unsupported option",
    );
}

#[test]
fn f16_args_is_always_the_builtin_object() {
    check(
        &["-nc", "--arg", "ARGS", "a", "$ARGS"],
        "",
        "{\"positional\":[],\"named\":{\"ARGS\":\"a\"}}\n",
    );
    check(
        &["-nc", "--argjson", "ARGS", "{}", "$ARGS.named.ARGS"],
        "",
        "{}\n",
    );
}

#[test]
fn f17_duplicate_plain_arguments_keep_one_binding() {
    check(
        &[
            "-nc",
            "--rawfile",
            "x",
            "tests/jq/edge_cases.json",
            "--arg",
            "x",
            "final",
            "[$x,$ARGS.named.x]",
        ],
        "",
        "[\"final\",\"final\"]\n",
    );
    check(
        &[
            "-nc",
            "--arg",
            "x",
            "1",
            "--arg",
            "x",
            "2",
            "[$x,$ARGS.named.x]",
        ],
        "",
        "[\"1\",\"1\"]\n",
    );
    check(
        &[
            "-nc",
            "--arg",
            "x",
            "1",
            "--argjson",
            "x",
            "2",
            "[$x,$ARGS.named.x]",
        ],
        "",
        "[2,2]\n",
    );
}

#[test]
fn f18_second_from_file_operand_is_data() {
    for flag in ["-f", "--from-file"] {
        check(
            &["-c", flag, "-", flag, "tests/jq/edge_cases.json"],
            "type",
            "\"array\"\n",
        );
    }
}

#[test]
fn f19_ieee_remainder_handles_ties_subnormals_and_infinity() {
    filter("[remainder(1;infinite),remainder(1e308;1e-308),remainder(5;2),remainder(7;2),remainder(-7;2),remainder(3;-2),remainder(-4;2),remainder(1;0)]", "[1,3.498445546245627e-309,1,-1,1,-1,-0,null]");
}

#[test]
fn f20_null_has_no_keys_of_any_type() {
    filter(
        "[null|has(null),has([]),has({}),has(true),((null,[],{},false)|in(null))]",
        "[false,false,false,false,false,false,false,false]",
    );
}

#[test]
fn f21_builtin_argument_stream_order_and_short_circuit() {
    filter(
        r#"[setpath((["x"],["y"]);(1,2))]"#,
        r#"[{"x":1},{"y":1},{"x":2},{"y":2}]"#,
    );
    filter("[pow((2,3);(2,3))]", "[4,9,8,27]");
    filter(
        r#"[setpath(error("x");empty),pow(error("x");empty),("a"|test(error("x");empty))]"#,
        "[]",
    );
    filter(
        r#""ab" | [[match(("b","a");("","i"))|.string],[test(("a","z");("","i"))]]"#,
        r#"[["b","a","b","a"],[true,false,true,false]]"#,
    );
    filter(
        r#""ab"|[capture(("(?<a>a)","(?<b>b)");("","i"))]"#,
        r#"[{"a":"a"},{"b":"b"},{"a":"a"},{"b":"b"}]"#,
    );
    // jq's wrappers for scan, split and sub bind the pattern before flags.
    filter(
        r#""ab"|[[scan(("b","a");("","i"))],[sub(("a","b");"X";("","i"))],[split(("a","b");("","i"))]]"#,
        r#"[["b","b","a","a"],["Xb","Xb","aX","aX"],[["","b"],["","b"],["a",""],["a",""]]]"#,
    );
}

#[test]
fn f22_interpolation_retains_the_locked_order() {
    // F22 is deferred. compat_regressions.rs:6418 and round17_applets_check
    // require left-to-right Cartesian order for plain and formatted strings.
    filter(r#"["\((1,2)):\((3,4))"]"#, r#"["1:3","1:4","2:3","2:4"]"#);
    filter(
        r#"[@uri "\("x y","z")/\(1,2)"]"#,
        r#"["x%20y/1","x%20y/2","z/1","z/2"]"#,
    );
    filter(r#"["\(empty):\(error("x"))"]"#, "[]");
    check(&["-nc", r#""\(input):\(input)""#], "1\n2\n", "\"1:2\"\n");
}

#[test]
fn f23_walk_object_values_take_only_the_first_output() {
    filter(
        r#"{a:1}|walk(if type=="number" then (.,error("x")) else . end)"#,
        r#"{"a":1}"#,
    );
    filter(
        r#"[1]|walk(if type=="number" then (.,.+1) else . end)"#,
        "[1,2]",
    );
}

#[test]
fn f24_fromstream_resets_after_roots_and_emits_empty_closes() {
    filter(
        "[fromstream(([[0],1],[[],2],[[0]],[[1]]))]",
        "[2,null,null]",
    );
}

#[test]
fn f25_leftmost_object_binding_wins_without_reversing_key_streams() {
    filter("{a:1,b:2,c:3} as {a:$x,b:$x,c:$x} | $x", "1");
    filter("{a:[1,2],b:3} as {a:[$x,$x],b:$x} | $x", "2");
    filter(
        r#"[{a:1,b:2} as {("a","b"):$x,("a","b"):$y}|[$x,$y]]"#,
        "[[1,1],[1,2],[2,1],[2,2]]",
    );
}

#[test]
fn f26_only_used_join_separators_need_to_concatenate() {
    filter(
        r#"[([]|join(null)),(["a"]|join(1)),(["a","b"]|join(null))]"#,
        r#"["","a","ab"]"#,
    );
    fails(&["-nc", r#"["a","b"]|join(1)"#], "", 5, "", "separator");
}

#[test]
fn f27_null_replacements_act_like_empty_strings() {
    filter(
        r#""aba"|[sub("a";null),gsub("a";null),sub("a";(null,"X"))]"#,
        r#"["ba","b","ba","Xba"]"#,
    );
}

#[test]
fn f28_abs_preserves_literal_spelling_and_signed_zero() {
    check(
        &["-c", "abs"],
        "9007199254740993\n-9007199254740993\n1.50\n-1.50\n-0.0\n0.0\n",
        "9007199254740993\n9007199254740993\n1.50\n1.50\n-0.0\n0.0\n",
    );
    filter("1.50 | [abs,fabs]", "[1.50,1.5]");
}

#[test]
fn f29_computed_numbers_compare_in_binary64() {
    check(
        &["-c", "[(.+0)==.,(.+0)<.,.>(.+0)]"],
        "9007199254740993\n1.0000000000000001\n",
        "[true,false,false]\n[true,false,false]\n",
    );
    filter("9007199254740993 > 9007199254740992", "true");
    // An optimized short input token still has decimal provenance.
    check(
        &[
            "-c",
            "[. < 1.0000000000000001, (.+0) == 1.0000000000000001]",
        ],
        "1",
        "[true,true]\n",
    );
}

#[test]
fn f30_iso_dates_require_uppercase_and_allow_unpadded_fields() {
    for name in ["fromdate", "fromdateiso8601"] {
        check(
            &["-c", name],
            "\"2024-1-1T00:00:00Z\"\n\"1970-01-01T0:0:0Z\"\n",
            "1704067200\n0\n",
        );
        for bad in ["1970-01-01t00:00:00Z", "1970-01-01T00:00:00z"] {
            fails(
                &["-c", name],
                &format!("\"{bad}\""),
                5,
                "",
                "does not match format",
            );
        }
    }
}

#[test]
fn f31_fromjson_strips_one_leading_bom() {
    filter(r#""\ufeff1"|fromjson"#, "1");
    filter(r#"[try ("1\ufeff"|fromjson) catch 7]"#, "[7]");
}

#[test]
fn f32_constant_non_string_object_keys_are_compile_errors() {
    for program in ["{(1):2}", "{(1+0):2}", "{(null):2}", "{([]):2}", "{({}):2}"] {
        fails(&["-c", program], "", 3, "", "as object key");
    }
    fails(&["-c", "{(.):2}"], "1", 5, "", "as object key");
    filter(r#"{("a"+"b"):2}"#, r#"{"ab":2}"#);
}

#[test]
fn f33_extended_numbers_do_not_relax_leading_zero_checks() {
    let raw = "{\"a\":-Infinity,\"b\":nan}\n";
    check(&["-rc", "[.a,.b]|@csv"], raw, "-1.7976931348623157e+308,\n");
    check(
        &["-rc", "[.a,(.a|length),.b,(.b|length)]"],
        raw,
        "[-1.7976931348623157e+308,1.7976931348623157e+308,null,null]\n",
    );
    check(
        &["-c", "."],
        "NaN\nInfinity\n-Infinity\n+1\n.5\n1.\n",
        "null\n1.7976931348623157e+308\n-1.7976931348623157e+308\n1\n0.5\n1\n",
    );
    check(
        &["-c", ".x"],
        r#"{"ignored":[NaN,Infinity,-Infinity,+1,.5,1.],"x":3}"#,
        "3\n",
    );
    filter(
        r#"["NaN","nan","Infinity","-Infinity","+1",".5","1."]|map(tonumber)|[(.[0]|isnan),(.[1]|isnan),(.[2]|isinfinite),(.[3]|isinfinite),.[4:]]"#,
        "[true,true,true,true,[1,0.5,1]]",
    );
    filter(r#""[+1.50,-.5,1.,NaN]"|fromjson"#, "[1.50,-0.5,1,null]");
    check(&["-nc", "--argjson", "n", "NaN", "$n|isnan"], "", "true\n");
    for bad in ["01", "00", "-01", "+01", ".", "+.", "1.e", "NaNx"] {
        fails(&["-c", "."], bad, 5, "", "parse error");
        fails(
            &["-nc", "--argjson", "n", bad, "$n"],
            "",
            2,
            "",
            "Invalid JSON",
        );
    }
}
