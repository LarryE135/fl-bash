//! Regression coverage for the built-in jq evaluator and its optimized paths.
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

fn shell() -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_flash-sh"));
    cmd.env("FLASH_SH_JQ", "builtin")
        .env_remove("FLASH_SH_NO_INPROC")
        .env_remove("FLASH_SH_APPLET")
        .arg("-c");
    cmd
}

fn run(script: &str, code: i32) -> Output {
    let output = shell().arg(script).output().unwrap();
    assert_eq!(output.status.code(), Some(code), "{script}: {output:?}");
    output
}

fn jq(filter: &str, want: &str) {
    let output = run(&format!("jq -nc '{filter}'"), 0);
    assert!(output.stderr.is_empty(), "{filter}: {output:?}");
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        format!("{want}\n"),
        "{filter}"
    );
}

#[test]
fn deep_path_operations_report_depth_errors() {
    for filter in [
        r#"null | setpath([range(10000) | "a"]; 1) | type"#,
        "reduce range(15000) as $_ (0; [.]) | delpaths([[range(15000) | 0]]) | type",
        "reduce range(50000) as $_ (0; [.]) | [limit(2; tostream)]",
    ] {
        let o = run(&format!("jq -nc '{filter}'"), 5);
        assert!(
            String::from_utf8_lossy(&o.stderr).contains("maximum nesting depth exceeded"),
            "{o:?}"
        );
    }
}

#[test]
fn deep_comparison_containment_sort_and_drop() {
    let deep = "reduce range(50000) as $_ (0; [.])";
    for (tail, want) in [
        (". == .", "true"),
        ("contains(.)", "true"),
        ("[., .] | sort | length", "2"),
        ("type", r#""array""#),
    ] {
        jq(&format!("{deep} | {tail}"), want);
    }
    jq(
        r#"(reduce range(50000) as $_ (0; {x:.})) as $a |
           (reduce range(50000) as $_ (1; {x:.})) as $b |
           [$a == $b, $a < $b, ($a | contains($b))]"#,
        "[false,true,false]",
    );
    jq(
        r#"[[{a:"ab"}, {a:"cd"}] | contains([{a:"c"},{a:"b"}]),
         ([1,2] | contains([2,3]))]"#,
        "[true,false]",
    );
}

#[test]
fn combinations_is_bounded_and_lazy() {
    jq(
        "[limit(3; [0,1] | combinations(100)) | [length, .[-2:]]]",
        "[[100,[0,0]],[100,[0,1]],[100,[1,0]]]",
    );
    let mut child = shell()
        .arg("jq -nc '[0,1] | combinations(100)'")
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let start = Instant::now();
    while child.try_wait().unwrap().is_none() {
        if start.elapsed() > Duration::from_secs(8) {
            let _ = child.kill();
            let _ = child.wait();
            panic!("combinations did not terminate");
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let output = child.wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(5), "{output:?}");
    assert!(String::from_utf8_lossy(&output.stderr).contains("iteration limit"));
}

#[test]
fn nested_generators_preserve_outer_stops() {
    let src = "(1,2,3) | limit(5; ., . + 10)";
    jq(
        &format!("[limit(1; {src}), first({src}), nth(0; {src}), nth(1; {src})]"),
        "[1,1,1,11]",
    );
    jq(
        r#"[isempty((1,error("boom")) | limit(5;.)),
        any((1,error("boom")) | limit(5; true,false); .),
        all((1,error("boom")) | limit(5; false,true); .),
        (1 | IN((1,error("boom")) | limit(5;.))),
        ({a:1} | .a |= ((10,error("boom")) | limit(5;.))),
        ([1] | map_values((10,error("boom")) | limit(5;.)))]"#,
        r#"[false,true,false,true,{"a":10},[10]]"#,
    );
}

#[test]
fn capture_preserves_output_before_parse_or_eval_errors() {
    for (data, filter, want) in [
        (r#"{"a":1}\n{"a":true}"#, "[.a, (.a | length)]", "[1,1]"),
        (r#"{"a":" hi "}\n{"a":2}"#, ".a |= trim", r#"{"a":"hi"}"#),
        (r#"{"a":1}\n{"a":01}"#, ".a", "1"),
        (r#"{"a":1}\n{"a":true}"#, ".a | length", "1"),
        (r#"{"a":1}\n42"#, "select(.a == 1)", r#"{"a":1}"#),
        (
            r#"{"a":1}\n42"#,
            "select(.a + 1) | .b = 9",
            r#"{"a":1,"b":9}"#,
        ),
    ] {
        let script =
            format!(r#"x=$(printf '{data}\n' | jq -c '{filter}'); printf 'CAP=<%s>\n' "$x""#);
        let o = run(&script, 0);
        assert_eq!(
            String::from_utf8_lossy(&o.stdout),
            format!("CAP=<{want}>\n"),
            "{script}"
        );
        assert!(!o.stderr.is_empty(), "{script}");
    }
}

#[test]
fn leading_zeroes_are_rejected_even_when_skipping_or_copying_raw_fields() {
    for number in ["01", "00", "-01", "01.5", "007"] {
        let o = run(&format!("printf '%s' '{number}' | jq -c '.'"), 5);
        assert!(String::from_utf8_lossy(&o.stderr).contains("Invalid numeric literal"));
    }
    for filter in [
        "[.a,.b]",
        "[.a,.b] | @csv",
        ".tags[]",
        r#".tags | join(",")"#,
        r#"to_entries[] | "\(.key)=\(.value)""#,
        "to_entries",
        ".b",
    ] {
        let script = format!(r#"printf '%s' '{{"a":007,"b":2,"tags":[01]}}' | jq -rc '{filter}'"#);
        assert!(run(&script, 5).stdout.is_empty(), "{script}");
    }
    run(r#"jq -nc --argjson x 01 '$x'"#, 2);
    jq(
        r#"[("01" | try fromjson), ("01" | try tonumber), ("[0,-0,0.5,-0.0,0e5]" | fromjson | length)]"#,
        "[5]",
    );
}

#[test]
fn nested_nan_equality_and_rank_order() {
    jq(
        r#"[[nan] == [nan], {a:nan} != {a:nan}, null < nan, false < nan, true < nan,
        nan < "a", nan < [], nan < {}, nan <= 1, 1 >= nan, nan != nan]"#,
        "[false,true,true,true,true,true,true,true,false,false,true]",
    );
}

#[test]
fn path_normalization_and_stream_selection() {
    jq(
        "[10,20,30,40] | [path(.[-1]),path(.[1.9]),path(.[-2:]),path(.[:2]),path(.[-1.2])]",
        r#"[[3],[1],[{"start":2,"end":4}],[{"start":0,"end":2}],[2]]"#,
    );
    jq(
        "[10,20,30] | [path(first(.[])),path(last(.[])),path(nth(1;.[])),path(limit(2;.[]))]",
        "[[0],[2],[1],[0],[1]]",
    );
    jq(
        "[10,20,30] | first(.[]) |= 99 | last(.[]) |= 88",
        "[99,20,88]",
    );
    jq("[10,20,30] | limit(2;.[]) |= . + 1", "[11,21,30]");
    jq(
        r#"{"a":1} | [path(try .a), path("a" as $k | .[$k]), ((try .a) |= 2), (("a" as $k | .[$k]) |= 99)]"#,
        r#"[["a"],["a"],{"a":2},{"a":99}]"#,
    );
    jq(
        r#"[1,0,nan,infinite,"x"] | [map(normals),map(finites),[path(.[]|normals)]]"#,
        "[[1],[1,0],[[0]]]",
    );
    run(r#"jq -nc '"hello" | del(.[1:3])'"#, 5);
}

#[test]
fn fused_add_waits_for_map_errors() {
    for body in ["map(.a)", "map(select(.) | .a)", "[.[] | select(.) | .a]"] {
        jq(
            &format!(r#"[{{a:1}},{{a:"bad"}},42] | try ({body} | add) catch ."#),
            r#""Cannot index number with string \"a\"""#,
        );
    }
}

#[test]
fn sorted_group_and_trim_diagnostics() {
    let o = run(
        r#"printf '{"k":"b","v":1}\n{"k":"b","v":"x"}\n{"k":"a","v":true}\n{"k":"a","v":1}\n' | jq -sc 'group_by(.k) | map({k:first.k, n:length, s:(map(.v)|add), mx:(map(.v)|max), mn:(map(.v)|min)})'"#,
        5,
    );
    assert!(
        String::from_utf8_lossy(&o.stderr)
            .contains("boolean (true) and number (1) cannot be added"),
        "{o:?}"
    );
    let o = run(r#"printf '{"a":2}' | jq -c '.a |= trim'"#, 5);
    assert!(
        String::from_utf8_lossy(&o.stderr).contains("number (2) only strings can be trimmed"),
        "{o:?}"
    );
}

#[test]
fn tonumber_and_stream_counts() {
    jq(
        r#"[" 123","123 ","\t123","123"] | map(try tonumber)"#,
        "[123]",
    );
    jq(
        "[nth(nan; 10,20,30),limit(1.5; 10,20,30),limit(nan; 9),limit(0; 9)]",
        "[10,20]",
    );
    run("jq -nc 'limit(-1; 1)'", 5);
}

#[test]
fn foreach_extract_can_stop_update() {
    jq(
        r#"[label $out | foreach (1,2) as $x (0; (1,error("boom")); break $out)]"#,
        "[]",
    );
    jq("[foreach (1,2) as $x (0; (.+1,.+2); .)]", "[1,2,3,4]");
}

#[test]
fn date_components_ordinals_and_invalid_dates() {
    jq(
        r#""Thu Feb 29 2024 12:05 PM +0000" | strptime("%a %b %d %Y %I:%M %p %z")"#,
        "[2024,1,29,12,5,0,4,59]",
    );
    jq(
        r#""Monday January  1 2024 12 AM Z" | strptime("%A %B %e %Y %I %p %z")"#,
        "[2024,0,1,0,0,0,1,0]",
    );
    jq(
        r#"["2024-060","2023-366","2024-000"] | map(try strptime("%Y-%j"))"#,
        "[[2024,1,29,0,0,0,4,59]]",
    );
    jq(
        r#"["2024-02-31","2023-02-29","2024-04-31","2000-02-29","1900-02-29"] | map(try (strptime("%F") | strftime("%F")))"#,
        r#"["2000-02-29"]"#,
    );
    jq(r#"[2024,0,1,-1,0,0,0,0] | strftime("%I")"#, r#""11""#);
}

#[test]
fn lone_surrogates_preserve_following_characters() {
    let o = run(
        r#"printf '%s' '["\uD800","\uDC00","\uD800\u0041","\uD800\uD83D\uDE00"]' | jq -c '.'"#,
        0,
    );
    assert_eq!(
        String::from_utf8_lossy(&o.stdout),
        "[\"�\",\"�\",\"�A\",\"�😀\"]\n"
    );
}

#[test]
fn slurp_map_error_precedes_add_error() {
    let o = run(
        r#"printf '{"n":1}\n{"n":"bad"}\n123\n' | jq -sc 'map(.n) | add'"#,
        5,
    );
    assert!(
        String::from_utf8_lossy(&o.stderr).contains(r#"Cannot index number with string "n""#),
        "{o:?}"
    );
}

#[test]
fn mktime_rejects_overflowing_dates() {
    for year in ["1e18", "-1e18"] {
        let o = run(&format!("jq -nc '[{year},0,1,0,0,0] | mktime'"), 5);
        assert!(
            String::from_utf8_lossy(&o.stderr).contains("out of range"),
            "{o:?}"
        );
    }
}
