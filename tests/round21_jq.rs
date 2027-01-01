//! Round 21 jq stream order, regex iteration and ISO date regressions.
use std::path::Path;
use std::process::Command;

fn builtin(filter: &str, expected: &str, status: i32) {
    for child in [false, true] {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_flash-sh"));
        cmd.env("FLASH_SH_JQ", "builtin")
            .env_remove("FLASH_SH_APPLET")
            .env_remove("FLASH_SH_NO_INPROC");
        if child {
            cmd.env("FLASH_SH_NO_INPROC", "1");
        }
        cmd.args(["-c", r#"jq -nc "$1""#, "jq", filter]);
        verify(&mut cmd, expected, status);
    }
}

fn verify(cmd: &mut Command, expected: &str, status: i32) {
    let output = cmd.output().unwrap();
    assert_eq!(output.status.code(), Some(status), "{cmd:?}: {output:?}");
    assert_eq!(String::from_utf8_lossy(&output.stdout), expected, "{cmd:?}");
    if status == 0 {
        assert!(output.stderr.is_empty(), "{cmd:?}: {output:?}");
    } else {
        assert!(
            String::from_utf8_lossy(&output.stderr).contains("does not match format"),
            "{cmd:?}: {output:?}"
        );
    }
}

fn check(filter: &str, result: &str) {
    check_status(filter, &format!("{result}\n"), 0);
}

// Keep the fixtures usable on hosts without the round 7 Windows oracle.
fn check_status(filter: &str, expected: &str, status: i32) {
    let oracle = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/round7/jq-windows-amd64.exe");
    if cfg!(windows) && oracle.is_file() {
        verify(
            Command::new(oracle).args(["-bnc", filter]),
            expected,
            status,
        );
    }
    builtin(filter, expected, status);
}

#[test]
fn alternative_streams_before_errors_and_only_falls_back_if_needed() {
    check(r#"[limit(1; (1, error("E")) // 2)]"#, "[1]");
    check(r#"[try ((1, error("E")) // 2) catch "C"]"#, r#"[1,"C"]"#);
    check("(false,null) // 9", "9");
    check(r#"[(false,0,null,2) // error("R")]"#, "[0,2]");
    check(r#"[try ((false,error("E")) // 9) catch .]"#, r#"["E"]"#);
}

#[test]
fn binary_rhs_drives_the_stream() {
    check(r#"[error("boom") + empty]"#, "[]");
    check(r#"[1,2] | [try (.a.b? == .c?) catch "E"]"#, "[]");
    check("[(1,2) + (10,20)]", "[11,12,21,22]");
    check(r#"[try ((1,2) + (3,error("R"))) catch .]"#, r#"[4,5,"R"]"#);
    check(r#"[try ((1,error("L")) + 4) catch .]"#, r#"[5,"L"]"#);
}

#[test]
fn assignments_evaluate_rhs_before_paths_except_update() {
    for op in ["=", "+=", "-=", "*=", "/=", "%=", "//="] {
        check(&format!("5 | [.a {op} empty]"), "[]");
    }
    check(r#"{"a":1} | [.[0] = empty]"#, "[]");
    check(r#"[try (5 | .a += error("R")) catch .]"#, r#"["R"]"#);
    check(r#"[try (.a = (1,error("R"))) catch .]"#, r#"[{"a":1},"R"]"#);
    check(
        r#"{"a":1}|[(.a |= empty),(.a += (1,2))]"#,
        r#"[{},{"a":2},{"a":3}]"#,
    );
}

#[test]
fn index_keys_and_slice_bounds_precede_targets_for_values_and_paths() {
    let input = r#"{"a":[1,2],"b":[3,4]}"#;
    check(&format!("{input} | [(.a,.b)[0,1]]"), "[1,3,2,4]");
    check(
        &format!("{input} | [path((.a,.b)[0,1])]"),
        r#"[["a",0],["b",0],["a",1],["b",1]]"#,
    );
    check(
        &format!("{input} | [(.a,.b)[(0,1):(1,2)]]"),
        "[[1],[3],[1,2],[3,4],[],[],[2],[4]]",
    );
    check(
        &format!("{input} | [path((.a,.b)[(0,1):2])]"),
        r#"[["a",{"start":0,"end":2}],["b",{"start":0,"end":2}],["a",{"start":1,"end":2}],["b",{"start":1,"end":2}]]"#,
    );
    for bounds in ["empty", "0:empty", "empty:", r#"empty:error("end")"#] {
        check(&format!(r#"[error("L")[{bounds}]]"#), "[]");
        check(&format!(r#"[path(error("L")[{bounds}])]"#), "[]");
    }
    check(r#"[[1,2] | try .[0,error("K")] catch .]"#, r#"[1,"K"]"#);
    check(
        r#"[[1,2] | try .[0:(1,error("E"))] catch .]"#,
        r#"[[1],"E"]"#,
    );
}

#[test]
fn global_empty_matches_include_the_end_of_nonempty_matches() {
    check(
        r#""aba"|[gsub("a*";"X"),[scan("a*")],[scan("a*";"l")],sub("a*";"X"),[splits("a*")],[scan("a*";"n")]]"#,
        r#"["XXbXX",["a","","a",""],["a","a",""],"Xba",["","","b","",""],["a","a"]]"#,
    );
    check(
        r#""aba"|[[match("(?<x>a*)";"g")|[.offset,.length,.captures[0].string]],[scan("(a*)")],gsub("(?<x>a*)";"[\(.x)]")]"#,
        r#"[[[0,1,"a"],[1,0,""],[2,1,"a"],[3,0,""]],[["a"],[""],["a"],[""]],"[a][]b[a][]"]"#,
    );
    check(
        r#"""|[gsub("";"X"),[scan("")],[match("";"g")|.offset],[splits("")]]"#,
        r#"["X",[""],[0],["",""]]"#,
    );
    check(r#""ab"|[match("^|$";"g")|.offset]"#, "[0,2]");
}

#[test]
fn fallback_advances_after_empty_matches_and_longest_searches_the_suffix() {
    check(
        r#""aba"|[gsub("(?=.)a*|$";"X"),[scan("(?=.)a*|$")],[match("(?=.)a*|$";"g")|.offset],[splits("(?=.)a*|$")]]"#,
        r#"["XXbXX",["a","","a",""],[0,1,2,3],["","","b","",""]]"#,
    );
    check(
        r#""abaa"|[[scan("a*";"l")],[scan("a*";"ln")],gsub("a*";"X";"l")]"#,
        r#"[["aa",""],["aa"],"abXX"]"#,
    );
    check(r#""bbb"|[match("a*";"gl")|.offset]"#, "[0,1,2,3]");
}

#[test]
fn unicode_progress_uses_character_boundaries() {
    check(
        r#""aλa"|[[match("λ*";"g")|[.offset,.length]],[scan("λ*")],gsub("λ*";"X")]"#,
        r#"[[[0,0],[1,1],[2,0],[3,0]],["","λ","",""],"XaXXaX"]"#,
    );
    // Windows jq 1.8.2 can retry inside a multibyte character after an
    // empty match. Both builtin engines must advance by one entire scalar.
    builtin(
        r#""é🐱"|[[match("";"g")|.offset],[match("(?=.)|$";"g")|.offset],gsub("";"-")]"#,
        "[[0,1,2],[0,1,2],\"-é-🐱-\"]\n",
        0,
    );
}

#[test]
fn todate_accepts_epoch_and_broken_down_time() {
    check(
        "[1700000000 | todate, (gmtime | todate), (gmtime | todateiso8601)]",
        r#"["2023-11-14T22:13:20Z","2023-11-14T22:13:20Z","2023-11-14T22:13:20Z"]"#,
    );
    check(
        r#""2024-02-29T12:34:56Z"|strptime("%Y-%m-%dT%H:%M:%SZ")|todateiso8601"#,
        r#""2024-02-29T12:34:56Z""#,
    );
}

#[test]
fn fromdate_requires_whole_seconds() {
    for name in ["fromdate", "fromdateiso8601"] {
        check_status(&format!(r#""2024-02-29T12:34:56.5Z"|{name}"#), "", 5);
        check(&format!(r#""2024-02-29T12:34:56Z"|{name}"#), "1709210096");
    }
}

#[test]
fn unmatched_capture_key_order_is_visible_in_compact_output() {
    check(
        r#""b"|match("(?<a>a)?(?<b>b)").captures"#,
        r#"[{"offset":-1,"string":null,"length":0,"name":"a"},{"offset":0,"length":1,"string":"b","name":"b"}]"#,
    );
    check(
        r#""b"|match("(a)?()b").captures"#,
        r#"[{"offset":-1,"string":null,"length":0,"name":null},{"offset":0,"string":"","length":0,"name":null}]"#,
    );
}
