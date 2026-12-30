//! Round 8 regressions for the built-in jq and awk applets.
use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};

fn run(script: &str, input: &str, dir: Option<&PathBuf>) -> Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_flash-sh"));
    if let Some(dir) = dir {
        cmd.current_dir(dir);
    }
    let mut child = cmd
        .args(["-c", script])
        .env("FLASH_SH_JQ", "builtin")
        .env("LC_ALL", "C.UTF-8")
        .env_remove("FLASH_SH_NO_INPROC")
        .env_remove("FLASH_SH_APPLET")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    if let Err(err) = child.stdin.take().unwrap().write_all(input.as_bytes()) {
        assert_eq!(err.kind(), std::io::ErrorKind::BrokenPipe, "{script}: {err}");
    }
    child.wait_with_output().unwrap()
}

fn check(script: &str, input: &str, want: &[u8]) {
    let out = run(script, input, None);
    assert!(
        out.status.success() && out.stderr.is_empty(),
        "{script}: {out:?}"
    );
    assert_eq!(out.stdout, want, "{script}");
}

fn jq(opts: &str, filter: &str, input: &str, want: &str) {
    for expr in [
        filter.to_owned(),
        format!("(. as $__x | $__x) | ({filter})"),
    ] {
        check(&format!("jq {opts} '{expr}'"), input, want.as_bytes());
    }
}

#[test]
fn jq_nan_operators_and_ordering() {
    for (filter, want) in [
        (
            "[nan == 1, nan == nan, nan != 1, nan != nan]",
            "[false,false,true,true]\n",
        ),
        (
            "[nan < 1, nan <= 1, nan > 1, nan >= 1, 1 <= nan]",
            "[false,false,false,false,false]\n",
        ),
        ("[3, nan, 1] | sort", "[null,1,3]\n"),
        ("[1,nan,2,nan,1] | unique", "[null,1,2]\n"),
        (
            "[3,nan,1,nan,2,1] | group_by(.)",
            "[[null,null],[1,1],[2],[3]]\n",
        ),
        ("[nan] | map(select(. == .))", "[]\n"),
    ] {
        jq("-nc", filter, "", want);
    }
}

#[test]
fn jq_exact_predicates_on_raw_and_parsed_records() {
    let input = "{\"x\":9007199254740992,\"v\":1}\n{\"x\":9007199254740993,\"v\":2}\n";
    for (opts, filter, want) in [
        (
            "-sc",
            "map(select(.x == 9007199254740993) | .v) | add",
            "2\n",
        ),
        (
            "-c",
            "select(.x == 9007199254740993) | {x: .x}",
            "{\"x\":9007199254740993}\n",
        ),
        ("-c", "select(.x == 9007199254740993) | .v", "2\n"),
        ("-c", "select(.x < 9007199254740993) | .v", "1\n"),
        ("-c", "select(9007199254740993 > .x) | .v", "1\n"),
        (
            "-r",
            r#"select(.x == 9007199254740993) | "\(.x):\(.v)""#,
            "9007199254740993:2\n",
        ),
        (
            "-r",
            "select(.x == 9007199254740993) | [.x,.v] | @csv",
            "9007199254740993,2\n",
        ),
        (
            "-c",
            "select(.x != 9007199254740992) | .x = 3",
            "{\"x\":3,\"v\":2}\n",
        ),
    ] {
        jq(opts, filter, input, want);
    }
    jq(
        "-c",
        "select(.x < 1.0000000000000001) | .x",
        "{\"x\":1}\n",
        "1\n",
    );
    jq(
        "-sc",
        "map(select((.x | length) < 1.0000000000000001)) | length",
        "{\"x\":\"a\"}",
        "1\n",
    );
}

#[test]
fn jq_add_and_updates_keep_literal_identity() {
    for n in ["9007199254740993", "1.00", "-9007199254740993"] {
        let want = format!("{n}\n");
        jq("-c", "add", &format!("[null,{n},null]"), &want);
        jq("-c", "map(.v) | add", &format!("[{{\"v\":{n}}}]"), &want);
        let ndjson = format!("{{\"v\":{n}}}\n{{}}\n");
        jq("-sc", "map(.v) | add", &ndjson, &want);
        jq(
            "-sc",
            "group_by(.k) | map(map(.v) | add)",
            &ndjson,
            &format!("[{n}]\n"),
        );
        for filter in [
            format!(".a = .missing + {n}"),
            format!(".a = {n} + .a"),
            format!(". + {{a: (.missing + {n})}}"),
        ] {
            jq("-c", &filter, "{\"a\":null}", &format!("{{\"a\":{n}}}\n"));
        }
    }
    jq("-c", "add", "[1.00,null,2]", "3\n");
}

#[test]
fn jq_empty_optional_results_and_null_keys_are_distinct() {
    for (filter, want) in [
        ("map(.k?) | add / length", "5\n"),
        ("map(.k?) | min", "5\n"),
        ("map(.k?) | max", "5\n"),
        ("map(.k?) | unique", "[5]\n"),
        ("map(.k?) | unique | length", "1\n"),
        ("unique_by(.k?) | length", "2\n"),
    ] {
        jq("-sc", filter, "{\"k\":5}\n123\n", want);
    }
    for (filter, want) in [
        ("unique_by(.k?)", "[123,{\"k\":null}]\n"),
        ("min_by(.k?)", "123\n"),
        ("max_by(.k?)", "{}\n"),
        ("sort_by(.k?) | .[:2]", "[123,false]\n"),
        ("sort_by(.k?) | reverse | .[:2]", "[{},null]\n"),
        ("map(.k?) | unique", "[null]\n"),
    ] {
        jq("-sc", filter, "{\"k\":null}\n123\nfalse\nnull\n{}", want);
    }
    jq(
        "-sc",
        "map(.k?) | add / length",
        "{\"k\":6}\n{}\nnull\n123",
        "2\n",
    );
}

#[test]
fn jq_short_circuit_and_predicate_errors_follow_filter_order() {
    for (opts, filter, input, error) in [
        (
            "-sc",
            "map(select((.a | length) > 0) | .v) | add",
            "{\"a\":true,\"v\":1}",
            "has no length",
        ),
        (
            "-sc",
            "map(select(.p == 1) | .k?) | add",
            "123",
            "Cannot index number",
        ),
        (
            "-c",
            "select((.y | length) > 0 and .x == 2) | .v = 99",
            "{\"x\":1,\"y\":true,\"v\":10}",
            "has no length",
        ),
        (
            "-c",
            "select((.y | length) > 0 and .x == 2) | del(.v)",
            "{\"x\":1,\"y\":true,\"v\":10}",
            "has no length",
        ),
        (
            "-c",
            r#"select((.y | startswith("a")) and .x == 2) | .v = 99"#,
            "{\"x\":1,\"y\":123}",
            "requires string",
        ),
    ] {
        let fast = run(&format!("jq {opts} '{filter}'"), input, None);
        let slow = run(
            &format!("jq {opts} '(. as $__x | $__x) | ({filter})'"),
            input,
            None,
        );
        assert_eq!(fast.status.code(), Some(5), "{filter}: {fast:?}");
        assert!(
            fast.stdout.is_empty() && String::from_utf8_lossy(&fast.stderr).contains(error),
            "{filter}: {fast:?}"
        );
        assert_eq!(fast.status, slow.status);
        assert_eq!(fast.stderr, slow.stderr);
    }
    jq(
        "-c",
        "select(.x == 2 and (.y | length) > 0) | del(.v)",
        "{\"y\":true,\"x\":1}",
        "",
    );
}

#[test]
fn awk_numeric_fields_and_unsigned_limits() {
    for suffix in ["", " END{}"] {
        check(
            &format!(r#"awk '{{printf "%c:%c\n", $1, $2}}{suffix}'"#),
            "65 hello\n0 abc\n",
            b"A:h\n\0:a\n",
        );
        for spec in ["u", "x", "X", "o"] {
            check(
                &format!(r#"awk '{{printf "%{spec}\n", $1}}{suffix}'"#),
                "1e21\n18446744073709551616\n-1e21\n",
                b"1e+21\n1.84467e+19\n-1e+21\n",
            );
        }
    }
    check(
        r#"awk 'BEGIN{printf "%#x|%+.3X|%x|%x|%c",1e21,1e21,18446744073709549568,-1,"65"}'"#,
        "",
        b"1.00000e+21|+1e+21|fffffffffffff800|ffffffffffffffff|6",
    );
}

#[test]
fn awk_c_locale_uses_bytes_in_case_and_padding() {
    for suffix in ["", " END{}"] {
        check(
            &format!("LC_ALL=C awk '{{print tolower($0)}}{suffix}'"),
            "ÉA\n",
            "Éa\n".as_bytes(),
        );
        check(
            &format!("LC_ALL=C awk '{{print toupper($0)}}{suffix}'"),
            "éa\n",
            "éA\n".as_bytes(),
        );
        check(
            &format!(
                r#"LC_ALL=C awk '{{printf "[%5s][%-5s][%.2s][%.1s]\n",$1,$1,$1,$1}}{suffix}'"#
            ),
            "éa\n",
            b"[  \xc3\xa9a][\xc3\xa9a  ][\xc3\xa9][\xc3]\n",
        );
    }
    check(
        r#"LC_ALL=C awk 'BEGIN{print toupper("éa"),length(tolower("É")),sprintf("%.1s","é")}'"#,
        "",
        b"\xc3\xa9A 2 \xc3\n",
    );
    check(
        r#"awk 'BEGIN{printf "[%5s][%.2s]", toupper("éa"),"éa"}'"#,
        "",
        "[   ÉA][éa]".as_bytes(),
    );
}

#[test]
fn awk_positional_arguments_are_consistent() {
    for script in [
        r#"awk 'BEGIN{printf "%s %1$d\n", 42}'"#,
        r#"awk 'BEGIN{print sprintf("%1$d %s", 42)}'"#,
        r#"awk 'BEGIN{printf "%2$*d", 4, 3}'"#,
    ] {
        let out = run(script, "", None);
        assert_eq!(out.status.code(), Some(2), "{out:?}");
        assert!(out.stdout.is_empty() && String::from_utf8_lossy(&out.stderr).contains("count$"));
    }
    check(
        r#"awk 'BEGIN{printf "%2$s=%1$d|%2$*1$s|%%", 4, "x"}'"#,
        "",
        b"x=4|   x|%",
    );
}

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        static SERIAL: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "flsh-filter-{}-{}",
            std::process::id(),
            SERIAL.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn awk_print_uses_ofmt_for_joined_numbers() {
    let dir = Fixture::new();
    for file in ["first", "second"] {
        fs::write(dir.0.join(file), "row\n").unwrap();
    }
    for (expr, want) in [("a[$1]", "1.23\n"), (r#"a[$1] "" "#, "1.2346\n")] {
        let script = format!("awk -v OFMT='%.2f' -v CONVFMT='%.4f' 'NR==FNR{{a[$1]=1.2345678;next}} $1 in a{{print {expr}}}' first second");
        let out = run(&script, "", Some(&dir.0));
        assert!(out.status.success() && out.stderr.is_empty(), "{out:?}");
        assert_eq!(out.stdout, want.as_bytes());
    }
}

#[test]
fn awk_deep_syntax_is_rejected_without_stack_overflow() {
    let dir = Fixture::new();
    fs::write(
        dir.0.join("deep.awk"),
        format!("BEGIN {{ print {}1{} }}", "(".repeat(3000), ")".repeat(3000)),
    )
    .unwrap();
    let out = run("awk -f deep.awk", "", Some(&dir.0));
    assert!(out.status.success() && out.stderr.is_empty(), "{out:?}");
    assert_eq!(out.stdout, b"1\n");
    for code in [
        format!("print {}1{}", "(0+".repeat(3000), ")".repeat(3000)),
        format!("{}print 1", "if (1) ".repeat(8000)),
        format!("{}print 1{}", "{".repeat(15000), "}".repeat(15000)),
        format!("print {}1", "!".repeat(12000)),
        format!("print {}1", "$".repeat(12000)),
        format!("print {}1", "1^".repeat(10000)),
        format!("print {}1", "1+".repeat(10000)),
    ] {
        fs::write(dir.0.join("deep.awk"), format!("BEGIN {{ {code} }}")).unwrap();
        let out = run("awk -f deep.awk", "", Some(&dir.0));
        assert_eq!(out.status.code(), Some(1), "{out:?}");
        assert!(
            out.stdout.is_empty()
                && String::from_utf8_lossy(&out.stderr).contains("nested too deeply")
        );
    }
    check(
        &format!("awk 'BEGIN{{print {}1{}}}'", "(".repeat(40), ")".repeat(40)),
        "",
        b"1\n",
    );
}

#[test]
fn awk_subarrays_are_independent_of_subsep_keys() {
    check(
        r#"awk 'BEGIN{a[1][2]="hi"; print a[1][2], isarray(a[1])}'"#,
        "",
        b"hi 1\n",
    );
    check(
        r#"awk 'function bump(row) {row[2]++}
        BEGIN{
            a[1,2]="flat"; a[1][2]=4; a[1][3]=7; bump(a[1])
            for (k in a[1]) n+=a[1][k]
            print n, a[1,2], (2 in a[1]), length(a), typeof(a[1])
            delete a[1][2]; print length(a[1]), (2 in a[1])
            delete a[1]; print length(a), (1 in a)
            split("z:x",a[2],":"); asort(a[2],a[3]); print a[2][1],a[3][1]
            i=1; a[2][i++]=3; a[2][--i]+=4; print a[2][1],i
        }'"#,
        "",
        b"12 flat 1 2 array\n1 0\n1 0\nz x\n7 1\n",
    );
    for script in [
        "awk 'BEGIN{a[1]=1; print a[1][2]}'",
        "awk 'BEGIN{a[1][2]=1; print a[1]}'",
    ] {
        let out = run(script, "", None);
        assert_eq!(out.status.code(), Some(2), "{out:?}");
        assert!(out.stdout.is_empty() && String::from_utf8_lossy(&out.stderr).contains("fatal"));
    }
}

#[test]
fn awk_subarray_arguments_and_deletion() {
    check(
        r#"awk 'BEGIN{split("a b",a[1]);print length(a[1]),typeof(a[1])}'"#,
        "",
        b"2 array\n",
    );
    check(
        r#"awk 'function init(row){row[2]=3}
        BEGIN{
            i=1; delete a[i++][i++]; print length(a),i
            init(a[i++]); print i,a[3][2]
            a[4]="z"; a[5]=9; asort(a,b); b[3][2]=7
            print b[1],b[2],a[3][2],b[3][2]
        }'"#,
        "",
        b"0 3\n4 3\n9 z 3 7\n",
    );
    for expr in ["asort(a,a[1])", "asorti(a[1],a)"] {
        let out = run(&format!("awk 'BEGIN{{a[1][2]=3;{expr}}}'"), "", None);
        assert_eq!(out.status.code(), Some(2), "{out:?}");
        assert!(String::from_utf8_lossy(&out.stderr).contains("subarray"));
    }
}
