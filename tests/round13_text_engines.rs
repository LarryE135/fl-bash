//! Wave R13-2A. Commands passed to check() are analyzed only.
use std::io::Write;
use std::process::{Command, Output, Stdio};

#[track_caller]
fn run(args: &[&str], input: &str, status: i32) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_flash-sh"))
        .args(args)
        .current_dir(std::env::temp_dir())
        .env("LC_ALL", "C.UTF-8")
        .env_remove("BASH_ENV")
        .env_remove("FLASH_SH_APPLET")
        .env_remove("FLASH_SH_NO_INPROC")
        .env_remove("FLASH_SH_EXTRA_FDS")
        .env_remove("FLASH_SH_ENCODED")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    if !input.is_empty() {
        if let Err(err) = child.stdin.take().unwrap().write_all(input.as_bytes()) {
            assert_eq!(err.kind(), std::io::ErrorKind::BrokenPipe, "{args:?}: {err}");
        }
    } else {
        drop(child.stdin.take());
    }
    let out = child.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(status), "{args:?}: {out:?}");
    out
}

#[track_caller]
fn check(script: &str, safe: bool) {
    let out = run(
        &["--check=read-only", "--json", "-c", script],
        "",
        i32::from(!safe),
    );
    let json = String::from_utf8(out.stdout).unwrap();
    let verdict = if safe { "read-only" } else { "denied" };
    assert!(
        json.contains(&format!(r#""verdict":"{verdict}","safe":{safe}"#)),
        "{script}: {json}"
    );
}

#[track_caller]
fn ok(script: &str, input: &str, expected: &str) {
    let out = run(&["-c", script], input, 0);
    assert!(out.stderr.is_empty(), "{script}: {out:?}");
    assert_eq!(String::from_utf8(out.stdout).unwrap(), expected, "{script}");
}

#[test]
fn awk_header_regex_and_division() {
    for header in [
        "if (1)",
        "if \\\n ((1))",
        "while ((0))",
        "for (i=0; i<1; ++i)",
    ] {
        check(
            &format!(r#"awk -v c='echo hi' 'BEGIN {{ {header} /"/; system(c); /"/ }}'"#),
            false,
        );
        ok(
            &format!(r#"awk 'BEGIN {{ $0="abc"; {header} /b/; print "ok" }}'"#),
            "",
            "ok\n",
        );
    }
    let script = "awk 'BEGIN { print (1 + 2) / 2 }'";
    check(script, true);
    ok(script, "", "1.5\n");
}

#[test]
fn sed_checker_stops_at_unescaped_boundaries() {
    for script in [
        r"printf 'a\n' | sed 's/a/echo hi\c/e;s/x/y/'",
        r"printf 'a\n' | sed 's1a1echo hi\x31e;s1x1y1'",
        r"printf 'a\n' | sed 's0a0echo hi\d10e;s0x0y0'",
        r"printf 'a\n' | sed 's0a0echo hi\o10e;s0x0y0'",
        r"printf 'a\n' | sed $'1a\\\nhi\\c\ne echo hi'",
        "sed '1i hi\\c\ne echo hi'",
        "sed '1c hi\\c\nw file'",
        r"sed 's/x/\c/w/'",
        r"sed 's/x/\c\/w dir/out'",
        "sed 'a text\\c\nw out'",
    ] {
        check(script, false);
    }
    check(r"sed 's/a/x\/e/;p'", true);
    check("sed '1i hi\\\ne echo hi'", true);
}

#[test]
fn sort_and_tag_option_boundaries() {
    for flags in [
        "-o out",
        "-roout",
        "--out=out",
        "--outp out",
        "--comp=cmd",
        "--compress-program cmd",
        "-T tmp",
        "-rTtmp",
        "--temp=tmp",
        "--temporary-directory tmp",
        "--files0=list",
        "--files0-from -",
    ] {
        check(&format!("sort {flags} data"), false);
    }
    check("sort -T -- -- -o", true);
    check(
        "sort --stable --numeric-sort --reverse --unique --key 1 --field-separator : data",
        true,
    );
    check(
        "sort --general-numeric-sort --version-sort --ignore-case --check data",
        true,
    );
    check("sort -- --output=x --temp=x --files0=list", true);
    for flags in ["-v v1", "--verify v1", "--points-at HEAD", "-v -- -d"] {
        check(&format!("git tag {flags}"), true);
    }
    for flags in [
        "v1.0",
        "-d v1",
        "-a t",
        "-f t",
        "-v -d v1",
        "--verify -s v1",
        "-v -u key t",
        "-v -m message t",
        "-v -F file t",
        "--verify -a t",
        "--verify -f t",
    ] {
        check(&format!("git tag {flags}"), false);
    }
}

#[test]
fn awk_aggregate_initial_counters() {
    let input = "a 1\nb 2\nc 3\n";
    for script in [
        "awk 'BEGIN{NR=10} {s+=$2} END{print NR,FNR,s}'",
        "awk -v NR=10 '{s+=$2} END{print NR,FNR,s}'",
    ] {
        ok(script, input, "13 3 6\n");
    }
    let group = "awk 'BEGIN{FNR=10} {s[$1]+=$2} END{print NR,FNR,length(s)}'";
    ok(group, input, "3 13 3\n");
    ok(group, "a 1\nb 2\na 3\n", "3 13 2\n");
    ok(
        "awk -v FNR=10 '{s+=$2} END{print NR,FNR,s}'",
        input,
        "3 13 6\n",
    );
    ok(
        "awk 'BEGIN{FNR=10} {s+=$2} END{print NR,FNR,s}' -",
        input,
        "3 3 6\n",
    );
}

#[test]
fn awk_signed_nonfinite_fields_and_formats() {
    ok(r#"awk '{print typeof($1), $1+0, ($1==$1), ($1==0), ($1!=0), ($1<0), ($1>0)}'"#,
       "+NaN\n-nan\nnan\ninf\n+inf\n-inf\n",
       "strnum +nan 0 0 1 0 0\nstrnum -nan 0 0 1 0 0\nstring 0 1 0 1 0 1\nstring 0 1 0 1 0 1\nstrnum +inf 1 0 1 0 1\nstrnum -inf 1 0 1 1 0\n");
    ok(r#"awk '{printf "%f %e %g %F %E %G %+F\n",$1,$1,$1,$1,$1,$1,$1}'"#,
       "+nan\n-NAN\n+inf\n-inf\n",
       "+nan +nan +nan NAN NAN NAN +NAN\n-nan -nan -nan -NAN -NAN -NAN -NAN\n+inf +inf +inf INF INF INF +INF\n-inf -inf -inf -INF -INF -INF -INF\n");
    ok(
        r#"awk 'BEGIN{print 1e400,sprintf("%G",1e400),sprintf("%+G",1e400); printf "%f\n",1e400}'"#,
        "",
        "+inf INF +INF\n+inf\n",
    );
}

#[test]
fn awk_empty_fpat_is_active_until_reassigned() {
    ok(
        r#"awk 'BEGIN{FPAT=""} {print NF}'"#,
        "ab cd\n\néé\n",
        "6\n0\n3\n",
    );
    ok(
        r#"awk 'BEGIN{FPAT="[a-z]+"} {print NF; FPAT=""}'"#,
        "ab12cd\nab\n",
        "2\n3\n",
    );
    ok(
        r#"awk -v FPAT= '{print NF, PROCINFO["FS"]; if(NR==1) FS=":"; else FIELDWIDTHS="1 1 1"}'"#,
        "a:b\na:b\na:b\n",
        "4 FPAT\n2 FS\n3 FIELDWIDTHS\n",
    );
}

#[test]
fn awk_recursion_is_bounded() {
    ok(
        "awk 'function f(n){return n ? 1+f(n-1) : 0} BEGIN{print f(257),f(1500)}'",
        "",
        "257 1500\n",
    );
    let out = run(&["-c", "awk 'function f(){return f()} BEGIN{f()}'"], "", 2);
    assert_eq!(out.stderr, b"awk: function call nesting too deep\n");
}

#[test]
fn awk_invalid_ere_literals() {
    for re in [
        "(?:ab)",
        "(?i)a",
        "(?<x>a)",
        "a{2",
        "[[:word:]]",
        "[[:notdef:]]",
    ] {
        let out = run(&["-c", &format!("awk '/{re}/'")], "ab\n", 1);
        assert!(!out.stderr.is_empty(), "{re}");
    }
    ok(
        r"awk '/[(][?]i[)]|[[:alpha:]]{2}/'",
        "(?i)\nab\n",
        "(?i)\nab\n",
    );
    run(&["-c", "awk 'BEGIN{print 1/0}'"], "", 2);
}

#[test]
fn awk_assignment_escapes_warn_once() {
    for (script, ch) in [
        (r"awk -v p='\.' 'BEGIN{print p,length(p)}'", "."),
        (r"awk '{print p,length(p)}' p='\q'", "q"),
    ] {
        let out = run(&["-c", script], "a\n", 0);
        assert_eq!(out.stdout, format!("{ch} 1\n").as_bytes());
        assert_eq!(
            out.stderr,
            format!("awk: warning: escape sequence '\\{ch}' treated as plain '{ch}'\n").as_bytes()
        );
    }
    ok(r"awk -v p='\\.' 'BEGIN{print p,length(p)}'", "", "\\. 2\n");
}

#[test]
fn sed_bounded_character_escapes() {
    ok(r"sed $'1i hi\\c\np'", "a\n", "hi\na\na\n");
    ok("sed '1a hi\\c\np'", "a\n", "a\na\nhi\n");
    ok("sed '1c hi\\c\np'", "a\n", "hi\n");
    ok(r"sed 's1a1x\x31p'", "a\n", "x\x03\nx\x03\n");
    ok(r"sed 's0a0x\d10p'", "a\n", "x\x01\nx\x01\n");
    ok(r"sed 's0a0x\o10p'", "a\n", "x\x01\nx\x01\n");
    ok(r"sed 's/a/x\c/p'", "a\n", "x\\\nx\\\n");
    ok(r"sed 's/a/x\cZ/p'", "a\n", "x\x1a\nx\x1a\n");
    ok(r"sed 's/a/x\/y/'", "a\n", "x/y\n");
    ok(r"sed 's/a/\c\//p'", "a\n", "o\no\n");
    run(&["-c", "sed '1i hi\\c\\\np'"], "a\n", 1);
}

#[test]
fn sed_in_place_requires_files() {
    let out = run(&["-c", "sed -i 's/a/b/'"], "a\n", 4);
    assert!(out.stdout.is_empty());
    assert_eq!(out.stderr, b"sed: no input files\n");
}

#[test]
fn grep_ere_closing_parens_and_errors() {
    ok("grep -E ')'", "(\n)\n", ")\n");
    ok("grep -E 'a)b'", "ab\na)b\n", "a)b\n");
    ok(r"grep -Eo '(a))\1'", "a)a\n", "a)a\n");
    ok("grep -E '[){}]'", ")\n{\n}\n", ")\n{\n}\n");
    ok("grep -Eo '[[:word:]]+'", "!a_1!\n", "a_1\n");
    ok("grep -E 'a{'", "a{\n", "a{\n");
    for script in [
        "grep -E 'a{}'",
        r"grep 'a\{\}'",
        r"grep 'a\{32768\}'",
        "grep -E 'a{32768}'",
        "grep -E 'a{1,32768}'",
        "grep -E 'a[[:notdef:]]'",
        "grep 'a[[:notdef:]]'",
        r"grep -E '(a)\1{32768}'",
    ] {
        let out = run(&["-c", script], "aa\n", 2);
        assert!(!out.stderr.is_empty(), "{script}");
    }
}
